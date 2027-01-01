#!/usr/bin/env python3
"""Verify an independent editorial review receipt against exact submission inputs.

The coordinator must authenticate the reviewer task's sender independently.
This local verifier binds inputs; it cannot authenticate a caller-supplied ID.
"""
import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

FORK = "yanchenko/zeroclaw"
UPSTREAM = "zeroclaw-labs/zeroclaw"
SHA = re.compile(r"[0-9a-f]{40}")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def load_json(data):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("Duplicate JSON key")
            result[key] = value
        return result

    def invalid_constant(value):
        raise ValueError("Invalid JSON constant")

    return json.loads(data, object_pairs_hook=unique, parse_constant=invalid_constant)


def binding(*, title, body, repo, head, base, head_ref, base_ref, draft,
            template=None, metadata=None, template_ref=None, risk=None):
    """Return the versioned binding, without attesting to any review."""
    title.decode("utf-8")
    body.decode("utf-8")
    if not title.strip():
        raise ValueError("Empty title")
    if repo not in {FORK, UPSTREAM}:
        raise ValueError("Unknown target repository")
    if any(not SHA.fullmatch(sha) for sha in (head, base)):
        raise ValueError("Full head and base SHAs required")
    if any(not ref or ref != ref.strip() for ref in (head_ref, base_ref)):
        raise ValueError("Exact head and base refs required")
    if type(draft) is not bool:
        raise ValueError("Draft disposition must be Boolean")
    result = {
        "version": 1, "title_sha256": digest(title), "body_sha256": digest(body),
        "repository": repo, "head": head, "base": base, "head_ref": head_ref,
        "base_ref": base_ref, "draft": draft,
    }
    upstream_inputs = (template, metadata, template_ref, risk)
    if repo == UPSTREAM:
        if base_ref != "master" or template_ref != base:
            raise ValueError("Upstream submission requires master and its exact template revision")
        if any(value is None for value in upstream_inputs):
            raise ValueError("Upstream template, metadata and risk required")
        template.decode("utf-8")
        if not SHA.fullmatch(template_ref) or risk not in {"low", "medium", "high"}:
            raise ValueError("Invalid upstream template revision or risk")
        meta = load_json(metadata)
        if not isinstance(meta, dict):
            raise ValueError("Metadata must be a JSON object")
        canonical = json.dumps(meta, sort_keys=True, separators=(",", ":"),
                               ensure_ascii=False, allow_nan=False).encode("utf-8")
        result.update(template_ref=template_ref, template_sha256=digest(template),
                      metadata_sha256=digest(canonical), risk=risk)
    elif any(value is not None for value in upstream_inputs):
        raise ValueError("Upstream-only inputs supplied for fork")
    return result


def verify(receipt, expected, *, author_id, reviewer_id):
    """Return the checked binding, requiring independently known task identities."""
    if (not author_id.strip() or not reviewer_id.strip() or
            author_id != author_id.strip() or reviewer_id != reviewer_id.strip() or
            author_id == reviewer_id):
        raise ValueError("Distinct nonempty author and reviewer IDs required")
    expected = {**expected, "author_id": author_id, "reviewer_id": reviewer_id,
                "decision": "GO"}
    actual = load_json(receipt)
    # Python's equality treats booleans as integers; require exact field types.
    if (not isinstance(actual, dict) or actual.keys() != expected.keys() or
            any(type(actual[key]) is not type(value) or actual[key] != value
                for key, value in expected.items())):
        raise ValueError("Editorial receipt does not match exact reviewed inputs or GO")
    return expected


def add_arguments(parser):
    for arg in ("title", "body", "editorial-receipt"):
        parser.add_argument("--" + arg, type=Path, required=True)
    for arg in ("head", "base", "head-ref", "base-ref", "author-id", "reviewer-id"):
        parser.add_argument("--" + arg, required=True)
    parser.add_argument("--repo", choices=[FORK, UPSTREAM], required=True)
    parser.add_argument("--draft", action="store_true")


def add_upstream_arguments(parser, *, required=False):
    for arg in ("template", "metadata"):
        parser.add_argument("--" + arg, type=Path, required=required)
    parser.add_argument("--template-ref", required=required)
    parser.add_argument("--risk", choices=["low", "medium", "high"], required=required)


def verify_args(args, *, title, body, template=None, metadata=None):
    expected = binding(title=title, body=body, repo=args.repo, head=args.head,
                       base=args.base, head_ref=args.head_ref, base_ref=args.base_ref,
                       draft=args.draft, template=template, metadata=metadata,
                       template_ref=args.template_ref, risk=args.risk)
    receipt = args.editorial_receipt.read_bytes()
    checked = verify(receipt, expected, author_id=args.author_id,
                     reviewer_id=args.reviewer_id)
    return checked, digest(receipt)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    add_arguments(parser)
    add_upstream_arguments(parser)
    args = parser.parse_args()
    try:
        template = args.template.read_bytes() if args.template else None
        metadata = args.metadata.read_bytes() if args.metadata else None
        _, checksum = verify_args(args, title=args.title.read_bytes(),
                                  body=args.body.read_bytes(), template=template,
                                  metadata=metadata)
        print(json.dumps({"editorial_receipt_sha256": checksum}, sort_keys=True))
        return 0
    except (ValueError, OSError, TypeError, AttributeError, OverflowError):
        print("ERROR: Missing, invalid or mismatched independent editorial receipt or inputs",
              file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
