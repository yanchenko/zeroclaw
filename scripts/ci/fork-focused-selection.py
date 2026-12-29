#!/usr/bin/env python3
"""Read-only exact-head selection for the fork-only diagnostic workflow."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ".github/ci/focused-tests-heads.json"
REPO = "yanchenko/zeroclaw"
REF = "refs/heads/ci/focused-tests"
LANES = {
    "15": ("telegram", "feat/telegram-account-voice"),
    "16": ("voice", "feat/gpt-live"),
    "19": ("capabilities", "feat/channel-interactive-capabilities"),
}
SHA = re.compile(r"[0-9a-f]{40}")
# One specific infrastructure-only retry, authorized after inspecting job
# 162645548142 (HTTP 403 before compilation); not a generic rerun interface.
RETRY_MARKER = "rate-limit-52566030836-capabilities"
RETRY_PARENT = "d150cd0cb940ae5120b2b4e8bd2aa1201c82fd42"
RETRY_PR = "19"
RETRY_HEAD = "bd383b1a0b698d4b3436e8b4b238af97699f5908"

def require(ok, message):
    if not ok:
        raise SystemExit(message)

def read_manifest(raw):
    # Refuse duplicate keys, unknown PRs and arbitrary branch/command data.
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, "duplicate focused PR entry")
            result[key] = value
        return result
    data = json.loads(raw, object_pairs_hook=unique)
    require(isinstance(data, dict) and set(data) in (set(LANES), set(LANES) | {"retry"}), "expected exactly PR15/16/19 with optional one-shot retry")
    require(all(isinstance(data[pr], str) and SHA.fullmatch(data[pr]) for pr in LANES), "invalid exact head")
    require("retry" not in data or data["retry"] == RETRY_MARKER, "invalid diagnostic retry")
    return data

def git(*args):
    return subprocess.check_output(["git", "-C", str(ROOT), *args], text=True).strip()

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None

def current_draft(pr, sha, token):
    lane, branch = LANES[pr]
    request = urllib.request.Request(
        f"https://api.github.com/repos/{REPO}/pulls/{pr}",
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": "zeroclaw-fork-focused-ci",
            "Authorization": "Bearer " + token,
        },
    )
    # Do not forward the read-only token to any redirect target.
    try:
        with urllib.request.build_opener(NoRedirect()).open(request, timeout=30) as response:
            data = json.load(response)
    except urllib.error.HTTPError as error:
        raise SystemExit(f"GitHub PR verification failed (HTTP {error.code})") from None
    except (urllib.error.URLError, TimeoutError, ValueError):
        raise SystemExit("GitHub PR verification failed") from None
    require(
        data.get("number") == int(pr) and data.get("state") == "open" and data.get("draft") is True
        and data["head"]["repo"]["full_name"] == REPO and data["head"]["ref"] == branch and data["head"]["sha"] == sha
        and data["base"]["repo"]["full_name"] == REPO and data["base"]["ref"] == "master",
        f"PR {pr} is not the exact open fork Draft head; update manifest after review",
    )
    return {"pr": pr, "sha": sha, "lane": lane}

def changed_heads(current, before, created, parent):
    if created:
        require(before == "0" * 40, "unexpected branch creation predecessor")
        require("retry" not in current, "retry cannot create diagnostic branch")
        return sorted(LANES)
    require(SHA.fullmatch(before) and before == parent, "expected one non-force manifest commit")
    prior = read_manifest(git("show", f"{before}:{MANIFEST}"))
    changed = {pr for pr in LANES if current[pr] != prior[pr]}
    if "retry" in current:
        require(before == RETRY_PARENT and "retry" not in prior, "diagnostic retry already consumed or wrong parent")
        require(current[RETRY_PR] == prior[RETRY_PR] == RETRY_HEAD, "retry must target the exact failed unchanged head")
        changed.add(RETRY_PR)
    return sorted(changed)

def select(current, token):
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    sha = os.environ["GITHUB_SHA"]
    require(
        os.environ.get("GITHUB_EVENT_NAME") == "push" and os.environ.get("GITHUB_REPOSITORY") == REPO
        and os.environ.get("GITHUB_REF") == REF and event.get("ref") == REF
        and event.get("repository", {}).get("full_name") == REPO and event.get("after") == sha
        and SHA.fullmatch(sha) and git("rev-parse", "HEAD") == sha
        and event.get("forced") is False and event.get("deleted") is False
        and isinstance(event.get("created"), bool),
        "not the reviewed fork focused push",
    )
    parent = "" if event["created"] else git("rev-parse", "HEAD^")
    changed = changed_heads(current, event["before"], event["created"], parent)
    matrix = {"include": [current_draft(pr, current[pr], token) for pr in changed]}
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as out:
        out.write("matrix=" + json.dumps(matrix, separators=(",", ":")) + "\n")
        out.write(f"has_jobs={'true' if changed else 'false'}\n")
    print(json.dumps(matrix))

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("select", "verify"))
    parser.add_argument("entry", nargs="*")
    args = parser.parse_args()
    # Step-local secret only; remove from this process environment before any
    # child process is launched. It is never an argument or workflow output.
    token = os.environ.pop("FOCUSED_READ_TOKEN", "")
    require(re.fullmatch(r"[A-Za-z0-9_.-]{1,4096}", token), "missing or invalid focused verification token")
    current = read_manifest((ROOT / MANIFEST).read_text())
    if args.mode == "select":
        require(not args.entry, "unexpected selection arguments")
        select(current, token)
    else:
        require(len(args.entry) == 3, "expected exact PR, sha, lane")
        pr, sha, lane = args.entry
        require(pr in LANES and current[pr] == sha and LANES[pr][0] == lane, "matrix differs from manifest")
        print(json.dumps(current_draft(pr, sha, token)))

if __name__ == "__main__":
    main()
