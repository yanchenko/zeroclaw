#!/usr/bin/env python3
"""Read-only public GitHub fork inventory for the SOP operator (no agent credentials)."""
import json
import re
import sys
from datetime import datetime, timezone
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

API = "https://api.github.com"
REPO = "yanchenko/zeroclaw"
SHA = re.compile(r"[0-9a-f]{40}")
MAX_PRS = 100
MAX_PATHS = 500


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def fetch(path, params):
    req = Request(API + path + "?" + urlencode(params), headers={
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "ZeroClaw-readonly-inventory",
    })
    with build_opener(NoRedirect()).open(req, timeout=20) as response:
        if response.status != 200:
            raise ValueError("unexpected GitHub HTTP status")
        raw = response.read(4_000_001)
        if len(raw) > 4_000_000:
            raise ValueError("GitHub response exceeds cap")
        payload = json.loads(raw)
        return payload, response.headers.get("Link", "")


def next_page(link, path, params, page, repo_id):
    """Validate Link metadata, but construct the next fixed API URL ourselves."""
    matches = re.findall(r'<([^>]+)>\s*;\s*rel="next"', link)
    if not matches:
        return None
    if len(matches) != 1:
        raise ValueError("ambiguous GitHub pagination")
    parsed = urlsplit(matches[0])
    alternate = path.replace("/repos/" + REPO, "/repositories/" + str(repo_id), 1) if repo_id is not None else None
    if (parsed.scheme, parsed.netloc) != ("https", "api.github.com") or parsed.path not in (path, alternate) or parsed.fragment:
        raise ValueError("unexpected GitHub Link target")
    query = parse_qs(parsed.query, strict_parsing=True)
    expected = {k:[str(v)] for k,v in params.items()}
    expected["page"] = [str(page+1)]
    if query != expected:
        raise ValueError("unexpected GitHub pagination query")
    return page + 1


def pages(get, path, params, cap, repo_id=None):
    page = 1
    items = []
    while True:
        rows, link = get(path, dict(params, page=page))
        if not isinstance(rows, list) or len(rows) > 100:
            raise ValueError("invalid GitHub page")
        items.extend(rows)
        if len(items) > cap:
            raise ValueError("GitHub inventory overflow")
        if repo_id is None and rows:
            repo_id = rows[0]["base"]["repo"]["id"]
        following = next_page(link, path, params, page, repo_id)
        if following is None:
            return items
        if not rows or len(items) >= cap:
            raise ValueError("incomplete GitHub inventory at cap")
        page = following


def identity(pr):
    number = pr["number"]
    head = pr["head"]
    base = pr["base"]
    repo = base["repo"]
    if type(number) is not int or number < 1 or repo["full_name"] != REPO or type(repo["id"]) is not int:
        raise ValueError("unexpected pull request identity")
    if not SHA.fullmatch(head["sha"]) or not SHA.fullmatch(base["sha"]):
        raise ValueError("invalid head or base SHA")
    if pr.get("state") != "open" or not isinstance(pr["title"], str):
        raise ValueError("non-open or malformed PR")
    changed = pr.get("changed_files")
    if changed is not None and (type(changed) is not int or not 0 <= changed <= MAX_PATHS):
        raise ValueError("changed-files bound exceeded")
    return (number, head["sha"], base["sha"], base["ref"], repo["id"], changed)


def valid_path(p):
    return isinstance(p,str) and bool(p) and not p.startswith("/") and ".." not in p.split("/") and "\0" not in p


def collect(get=fetch, now=lambda:datetime.now(timezone.utc)):
    path = "/repos/"+REPO+"/pulls"
    params = {"state":"open","per_page":100}
    before = pages(get,path,params,MAX_PRS)
    ids = [identity(p) for p in before]
    if len({x[0] for x in ids}) != len(ids) or len({x[4] for x in ids}) > 1:
        raise ValueError("duplicate or conflicting PR identities")
    out=[]
    for pr, ident in zip(before, ids):
        number, head, _, _, repo_id, count = ident
        file_path=f"{path}/{number}/files"
        rows=pages(get,file_path,{"per_page":100},MAX_PATHS,repo_id)
        if count is not None and len(rows)!=count:
            raise ValueError("incomplete changed-file count")
        names=set()
        primary=set()
        for row in rows:
            name=row["filename"]
            if not valid_path(name) or name in primary:
                raise ValueError("duplicate or invalid changed file")
            primary.add(name); names.add(name)
            if row.get("status") == "renamed" or "previous_filename" in row:
                previous=row.get("previous_filename")
                if not valid_path(previous):
                    raise ValueError("rename has no valid previous path")
                names.add(previous)
        if len(names)>MAX_PATHS:
            raise ValueError("too many changed paths including renames")
        out.append({"number":number,"title":pr["title"],"head_sha":head,"paths":sorted(names),"count_verified":count is not None})
    after=pages(get,path,params,MAX_PRS)
    if sorted(ids)!=sorted(identity(p) for p in after):
        raise ValueError("open PR set, head or base changed during collection")
    return {"repo":REPO,"complete":True,"observed_at":now().isoformat(),"prs":out}


def main():
    try:
        result=collect()
    except (HTTPError,URLError,OSError,ValueError,KeyError,TypeError,IndexError,RuntimeError) as exc:
        print(json.dumps({"repo":REPO,"complete":False,"observed_at":datetime.now(timezone.utc).isoformat(),"prs":[],"error":type(exc).__name__}))
        return 1
    print(json.dumps(result))
    return 0

if __name__=="__main__":
    sys.exit(main())
