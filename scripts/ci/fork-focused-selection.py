#!/usr/bin/env python3
"""Read-only exact-head selection for the fork-only diagnostic workflow."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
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
    require(isinstance(data, dict) and set(data) == set(LANES), "expected exactly PR15/16/19")
    require(all(isinstance(v, str) and SHA.fullmatch(v) for v in data.values()), "invalid exact head")
    return data

def git(*args):
    return subprocess.check_output(["git", "-C", str(ROOT), *args], text=True).strip()

def current_draft(pr, sha):
    lane, branch = LANES[pr]
    request = urllib.request.Request(
        f"https://api.github.com/repos/{REPO}/pulls/{pr}",
        headers={"Accept": "application/vnd.github+json", "User-Agent": "zeroclaw-fork-focused-ci"},
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        data = json.load(response)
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
        return sorted(current)
    require(SHA.fullmatch(before) and before == parent, "expected one non-force manifest commit")
    prior = read_manifest(git("show", f"{before}:{MANIFEST}"))
    return sorted(pr for pr in current if current[pr] != prior[pr])

def select(current):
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
    matrix = {"include": [current_draft(pr, current[pr]) for pr in changed]}
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as out:
        out.write("matrix=" + json.dumps(matrix, separators=(",", ":")) + "\n")
        out.write(f"has_jobs={'true' if changed else 'false'}\n")
    print(json.dumps(matrix))

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("select", "verify"))
    parser.add_argument("entry", nargs="*")
    args = parser.parse_args()
    current = read_manifest((ROOT / MANIFEST).read_text())
    if args.mode == "select":
        require(not args.entry, "unexpected selection arguments")
        select(current)
    else:
        require(len(args.entry) == 3, "expected exact PR, sha, lane")
        pr, sha, lane = args.entry
        require(pr in LANES and current[pr] == sha and LANES[pr][0] == lane, "matrix differs from manifest")
        print(json.dumps(current_draft(pr, sha)))

if __name__ == "__main__":
    main()
