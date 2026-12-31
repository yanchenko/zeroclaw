#!/usr/bin/env python3
"""Fork-only, read-only PR body preflight. Metadata must come from live GitHub.

This checks mechanical consistency, not truthfulness of arbitrarily supplied
metadata or semantic quality. The submission procedure requires independent
source/editorial review and a fresh same-input verification before writing.
"""
import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

SHA = re.compile(r"[0-9a-f]{40}")
RUN = re.compile(r"(?:\[([^\]\n]+)\]\()?(https://github\.com/([\w.-]+/[\w.-]+)/actions/runs/(\d+)(?:/job/(\d+))?)(?:\))?")
RANGE = re.compile(r"https://github\.com/([\w.-]+/[\w.-]+)/compare/([0-9a-f]{40})\.\.\.([0-9a-f]{40})")
PRIVATE = re.compile(r"(?i)(?:/Users/[^/\s]+/|/home/[^/\s]+/|/workspace/scratch/|/tmp/(?:zc-|codex-)[^\s]+|[A-Z]:\\Users\\[^\\\s]+\\)")
ATTRIBUTION = re.compile(r"(?im)^\s*(?:co-authored-by:.*(?:Claude|Codex|ChatGPT|Copilot|Gemini|\[bot\])|(?:Created|Generated) with (?:Claude Code|Codex|ChatGPT))\b")
PLACEHOLDER = re.compile(r"(?i)^(?:\(?\s*(?:yes\s*/\s*no|yes/no|TBD|TODO|fill in|insert here|your answer|<sha>|<insert[^>]*>)\s*\)?[.!]?|\s*)$")
YES_NO = re.compile(r"^(?:yes|no)\b", re.I)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def clean(text):
    return re.sub(r"<!--.*?-->", "", text, flags=re.S)


def normal(label):
    return re.sub(r"[^a-z0-9]+", " ", re.sub(r"\([^)]*required[^)]*\)", "", label.lower())).strip()


def sections(text):
    result, name, lines, fence = {}, None, [], False
    for line in clean(text).splitlines():
        if re.match(r"^\s*(?:```|~~~)", line):
            fence = not fence
        match = re.match(r"^#{2,3}\s+(.+?)\s*$", line) if not fence else None
        if match:
            if name is not None:
                result[name] = "\n".join(lines)
            name, lines = normal(match.group(1)), []
        elif name is not None:
            lines.append(line)
    if name is not None:
        result[name] = "\n".join(lines)
    return result


def fields(text):
    result = {}
    for line in text.splitlines():
        match = re.match(r"^\s*[-*]\s+(?:\*\*(.+?)\*\*|([^?:]+[?:]))\s*:?[ \t]*(.*)$", line)
        if match:
            label = (match.group(1) or match.group(2)).strip()
            result[normal(label)] = match.group(3).strip().lstrip(":").strip()
    return result


def answer(values, *labels):
    return next((v for label in labels if (v := values.get(normal(label))) is not None), None)


def meaningful(value):
    return value is not None and not PLACEHOLDER.fullmatch(value)


def explicit_yes(value):
    return bool(value and re.match(r"^yes\b", value, re.I))


def explicit_no(value):
    return bool(value and re.match(r"^no\b", value, re.I))


def check(body, template, meta, *, head, base, draft, risk, template_ref):
    text, template_text = body.decode("utf-8"), template.decode("utf-8")
    errors, warnings = [], []
    def need(condition, message):
        if not condition:
            errors.append(message)

    for value, label in [(head, "head"), (base, "base"), (template_ref, "template revision")]:
        need(isinstance(value, str) and bool(SHA.fullmatch(value)), f"Invalid full SHA: {label}")
    need(meta.get("head") == head and meta.get("base") == base, "Metadata head/base differs from live submission")
    need(meta.get("draft") is draft, "Metadata draft disposition differs from intended submission")
    need(meta.get("template_ref") == template_ref and meta.get("template_sha256") == digest(template),
         "Live upstream template revision/hash differs from reviewed snapshot")
    need(not PRIVATE.search(text), "Private local path in public body")
    need(not ATTRIBUTION.search(text), "Generated attribution/internal footer in public body")

    part, model = sections(text), sections(template_text)
    # New required top-level sections in the live template are not silently ignored.
    conditional = {"rollback", "supersede attribution"}
    for heading in model:
        if heading not in conditional and heading not in {"how you can test when useful", "how i tested"}:
            need(heading in part and (heading == "testing" or meaningful(part[heading])), f"Missing/empty section: {heading}")
    summary = part.get("summary", "")
    sf = fields(summary)
    need(answer(sf, "base branch") in {"`master`", "master", "`master` (all contributions)"},
         "Upstream submission must identify master as base")
    need(meaningful(answer(sf, "scope boundary", "scope")), "Missing scope boundary")
    need(meaningful(answer(sf, "blast radius")), "Missing blast radius")
    # The summary's change/why and issue relationships can be compact prose,
    # not necessarily literal field labels.
    need(meaningful(answer(sf, "linked issue(s)", "linked issues")) or
         bool(re.search(r"\b(?:Depends on|Related|Closes|Fixes|Resolves|Supersedes)\s+#\d+", summary, re.I)),
         "Missing linked issue disposition (or None)")
    narrative = [line for line in summary.splitlines() if line.strip().startswith("-")
                 and not re.match(r"^\s*-\s+\*\*(?:Base branch|Scope boundary|Blast radius|Linked issue)", line)]
    need(bool(narrative) or meaningful(answer(sf, "what changed and why")), "Missing change/why summary")

    manual = next((v for k,v in part.items() if k.startswith("how you can test")), "")
    mf = fields(manual)
    review = answer(mf, "reviewer testing requested")
    need(bool(review and (re.match(r"^yes\b", review, re.I) or re.match(r"^n/a\b\s*[-—;:.]?\s*\S", review, re.I))),
         "Reviewer testing needs Yes or N/A with reason")
    if explicit_yes(review):
        for label, aliases in [
            ("interfaces exercised", ("interface(s) exercised", "interfaces", "interface")),
            ("setup", ("setup / preconditions", "setup")),
            ("steps", ("steps to run", "steps")),
            ("expected after", ("expected on this branch (after)", "expected")),
            ("prior before", ("prior behavior on master (before)", "prior behavior on `master` (before)", "before")),
        ]:
            need(meaningful(answer(mf, *aliases)), f"Manual A/B missing {label}")

    testing = part.get("how i tested", "")
    for claimed in re.findall(r"(?i)\bcurrent(?:\s+(?:head|revision))?\s+`?([0-9a-f]{7,40})`?", testing):
        need(head.startswith(claimed.lower()), "Current revision claim disagrees with exact head")
    tf = fields(testing)
    for label, aliases in [
        ("CI basis", ("CI checks relied on and why they cover this change", "CI checks relied on", "CI evidence")),
        ("coverage gap", ("known CI coverage gap, if any", "coverage gap", "known CI coverage gap")),
        ("command/output evidence", ("commands run and tail output", "commands and output", "commands")),
        ("manual verification/disposition", ("beyond CI, what did you manually verify", "beyond CI", "manual verification")),
        ("visual evidence disposition", ("visual interface evidence",)),
        ("tested revision/evidence path", ("tested revision, interface, and evidence path", "tested revision and evidence path")),
        ("skip disposition", ("if any command was intentionally skipped, why", "skipped checks")),
    ]:
        v = answer(tf, *aliases)
        need(meaningful(v), f"Testing missing {label}")
    visual = answer(tf, "visual interface evidence")
    if visual and not re.match(r"^n/a\b", visual, re.I):
        need(meaningful(answer(tf, "screenshot or exact-output evidence")) or
             bool(re.search(r"https://github\.com/user-attachments/assets/|!\[.*?\]\(|<img\b", testing)),
             "Visual evidence has no screenshot or exact-output evidence")
        need(meaningful(answer(tf, "action or changed state and observed result")),
             "Visual/interaction evidence needs changed state and observed result")

    security = fields(part.get("security privacy impact", ""))
    compatibility = fields(part.get("compatibility", ""))
    # These are semantic groups, not a second copy of the template prose.
    security_prompts = [
        ("permissions", ("new permissions, capabilities, or file system access scope", "new permissions or file access", "new permissions, capabilities or file access")),
        ("network", ("new external network calls",)),
        ("credentials", ("secrets / tokens / credentials handling changed", "secrets/tokens/credentials changed", "credentials handling changed")),
        ("PII", ("PII, real identities, or personal data in diff, tests, fixtures, or docs", "PII or real user data")),
        ("untrusted content", ("prompt injection or untrusted model-visible text introduced/changed", "untrusted model-visible content changed")),
    ]
    security_values = []
    for label, aliases in security_prompts:
        v = answer(security, *aliases)
        security_values.append(v)
        need(bool(meaningful(v) and YES_NO.match(v)), f"Security needs explicit Yes/No: {label}")
    if any(explicit_yes(v) for v in security_values):
        mitigation = answer(security, "if any yes describe the risk and mitigation", "risk and mitigation")
        need(meaningful(mitigation) or any(explicit_yes(v) and len(v.split()) > 5 for v in security_values),
             "Security Yes needs a risk and mitigation explanation")
    comp_values = []
    for label, aliases in [
        ("compatibility", ("backward compatible",)),
        ("surface", ("config / env / CLI surface changed", "config/env/CLI changed")),
        ("toolchain", ("Rust/MSRV/toolchain floor changed", "Rust/MSRV/toolchain changed")),
    ]:
        v = answer(compatibility, *aliases)
        comp_values.append(v)
        need(bool(meaningful(v) and YES_NO.match(v)), f"Compatibility needs explicit Yes/No: {label}")
    if explicit_no(comp_values[0]) or any(explicit_yes(v) for v in comp_values[1:]):
        upgrade = answer(compatibility, "if backward compatibility is no or either surface/floor question is yes exact upgrade steps for existing users", "upgrade steps")
        need(meaningful(upgrade) or any(v and len(v.split()) > 5 for v in comp_values),
             "Compatibility change needs exact upgrade steps")
    if risk in {"medium", "high"}:
        rf = fields(part.get("rollback", ""))
        for label in ["fast rollback command/path", "feature flags or config toggles", "observable failure symptoms"]:
            need(meaningful(answer(rf, label)), f"Rollback missing {label}")
    if re.search(r"\bSupersedes\s+#\d+", summary, re.I):
        su = fields(part.get("supersede attribution", ""))
        need(meaningful(answer(su, "superseded PRs + authors")), "Missing superseded authors")
        need(meaningful(answer(su, "scope materially carried forward")), "Missing carried-forward scope")
        trailers = answer(su, "co-authored-by trailers added in commit messages for incorporated contributors")
        need(bool(meaningful(trailers) and YES_NO.match(trailers)), "Supersede needs trailer disposition")
        if explicit_no(trailers):
            need(meaningful(answer(su, "if no why")), "Missing no-trailer reason")
    for name, section in part.items():
        for label, value in fields(section).items():
            # Empty label values may introduce a following table/code block.
            if value and PLACEHOLDER.fullmatch(value):
                errors.append(f"Unresolved placeholder: {name} / {label}")
    # A template copied unchanged must not pass using its instruction text.
    for phrase in ("(2 to 5 bullets; the diff shows", "(the exact click-through or command sequence)",
                   "(for example, `None after the docs and links gates`)", "(`Yes/No`)"):
        need(phrase not in text, "Unresolved upstream template instruction")

    runs = {}
    for run in meta.get("runs", []):
        key = (run.get("repo"), str(run.get("run_id")), str(run["job_id"]) if "job_id" in run else None)
        need(key not in runs, "Duplicate run metadata")
        runs[key] = run
    links = list(RUN.finditer(text))
    for match in links:
        label, _, repo, run_id, job_id = match.groups()
        run = runs.get((repo, run_id, job_id))
        if not run:
            errors.append(f"No independently fetched metadata for run {run_id}" + (f" job {job_id}" if job_id else ""))
            continue
        rhead, rbase, tier, state = (run.get(k) for k in ("head", "base", "tier", "state"))
        need(bool(isinstance(rhead, str) and SHA.fullmatch(rhead)), f"Run {run_id}: missing resolved head")
        need(bool(isinstance(rbase, str) and SHA.fullmatch(rbase)), f"Run {run_id}: missing resolved base")
        need(tier in {"fast", "full", "upstream"}, f"Run {run_id}: unknown tier")
        need(state in {"success", "failure", "pending", "skipped", "unavailable"}, f"Run {run_id}: unknown conclusion")
        # Local clause, not unrelated later claims about the current PR.
        line = text[match.end():].splitlines()[0] if match.end() < len(text) else ""
        before = text[text.rfind("\n", 0, match.start()) + 1:match.start()]
        prefix = re.split(r";|\.\s", before)[-1]
        clause = (prefix + " " + (label or "") + " " + re.split(r";|\.\s", line, maxsplit=1)[0]).lower()
        positive = re.sub(r"\b(?:not|no|never)\s+(?:yet\s+)?(?:passed|green|success(?:ful)?|succeeded)\b", "", clause)
        says_green = bool(re.search(r"\b(?:passed|green|success(?:ful)?|succeeded)\b", positive))
        says_pending = bool(re.search(r"\b(?:pending|awaits|running|queued|not run|unavailable)\b", clause))
        need(not says_green or state == "success", f"Run {run_id}: success claim disagrees with actual conclusion")
        need(not says_pending or state != "success" or says_green, f"Run {run_id}: pending claim stale")
        need(not (tier == "fast" and re.search(r"\b(?:upstream|full)\s+(?:ci|quality gate|gate|validation)\b", clause)),
             f"Run {run_id}: fork fast evidence called full/upstream")
        need(not (repo == "yanchenko/zeroclaw" and tier == "upstream"), f"Run {run_id}: invalid upstream evidence repository")
        # An older explicitly named revision is legitimate historical evidence.
        if rhead != head or rbase != base:
            quoted = re.findall(r"\b[0-9a-f]{7,40}\b", clause)
            historical = isinstance(rhead, str) and any(rhead.startswith(x) for x in quoted)
            if rhead == head:
                historical &= bool(re.search(r"\b(?:previous|earlier|old)\s+base\b", clause))
            need(bool(historical), f"Run {run_id}: non-current evidence is not identified as historical exact head/base")
    if not links and re.search(r"(?i)\b(?:CI|Quality Gate)\s+(?:passed|green|succeeded)\b", testing):
        errors.append("CI success claim has no linked independently checked run")

    # Only the explicit in-stack parent is an incremental review boundary.
    parent = meta.get("stacked_parent")
    comparisons = list(RANGE.finditer(summary))
    if parent is not None or comparisons:
        need(isinstance(parent, dict), "Incremental range needs independently fetched parent metadata")
        if isinstance(parent, dict):
            number, phead, pstate = (parent.get(k) for k in ("number", "head", "state"))
            need(type(number) is int and bool(re.search(rf"\bDepends on\s+#{number}\b", summary, re.I)),
                 "Missing exact upstream dependency reference")
            need(bool(isinstance(phead, str) and SHA.fullmatch(phead)), "Invalid exact dependency head")
            need(pstate in {"open", "merged"}, "Dependency is closed unmerged or unknown")
            if pstate == "open":
                need(draft, "Stacked child must remain Draft while parent is open")
            cmp = parent.get("compare", {})
            need(cmp.get("base") == phead and cmp.get("head") == head and
                 cmp.get("status") == "ahead" and cmp.get("merge_base") == phead,
                 "Dependency range does not match actual ancestor comparison")
            need(any(m.group(1) == "yanchenko/zeroclaw" and m.group(2) == phead and m.group(3) == head for m in comparisons),
                 "Missing immutable exact parent-to-child review URL")

    paras = [re.sub(r"\s+", " ", p.strip().lower()) for p in re.split(r"\n\s*\n", text) if len(p.strip()) >= 100]
    if len(set(paras)) != len(paras):
        warnings.append("Repeated paragraph: keep the clearest occurrence")
    if any(len(block.splitlines()) > 18 for block in re.findall(r"```.*?\n(.*?)```", text, re.S)):
        warnings.append("Long fenced output: keep relevant tails, not complete logs")
    if re.search(r"(?i)\b(?:disk space|local checkout|missing generated (?:files|types)|runner quota|internal agent|worktree cleanup)\b", text):
        warnings.append("Check that local workflow/failure detail is necessary to understand a remaining evidence gap")
    return errors, warnings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("body", "template", "metadata"):
        parser.add_argument("--" + arg, type=Path, required=True)
    for arg in ("head", "base", "template-ref"):
        parser.add_argument("--" + arg, required=True)
    parser.add_argument("--draft", action="store_true")
    parser.add_argument("--risk", choices=["low", "medium", "high"], required=True)
    parser.add_argument("--editorial-approved", action="store_true", help="Independent exact-source/editorial review completed")
    parser.add_argument("--verify", type=Path, help="Compare with prior reviewed receipt; re-read inputs first")
    args = parser.parse_args()
    try:
        body, template, metadata = (getattr(args, f).read_bytes() for f in ("body", "template", "metadata"))
        meta = json.loads(metadata)
        errors, warnings = check(body, template, meta, head=args.head, base=args.base,
                                draft=args.draft, risk=args.risk, template_ref=args.template_ref)
        for warning in warnings:
            print("WARN: " + warning, file=sys.stderr)
        for error in errors:
            print("ERROR: " + error, file=sys.stderr)
        if errors:
            return 1
        receipt = {"body_sha256": digest(body), "head": args.head, "base": args.base,
                   "template_ref": args.template_ref, "template_sha256": digest(template),
                   "metadata_sha256": digest(metadata), "draft": args.draft, "risk": args.risk}
        if args.verify:
            if json.loads(args.verify.read_bytes()) != receipt:
                print("ERROR: Reviewed receipt no longer matches exact submission inputs", file=sys.stderr)
                return 1
        elif not args.editorial_approved:
            print("ERROR: Independent source/editorial approval required to issue receipt", file=sys.stderr)
            return 1
        print(json.dumps(receipt, sort_keys=True))
        return 0
    except (ValueError, OSError, TypeError, AttributeError) as error:
        # Never dump body, paths or potentially sensitive metadata.
        print(f"ERROR: Invalid preflight input ({type(error).__name__})", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
