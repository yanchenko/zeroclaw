#!/usr/bin/env python3
"""Reject dashboard Fluent messages without a production TypeScript reference.

The static value compiler checks syntax and creates the English-key union;
TypeScript checks all required references in the opposite direction. Finite
computed labels use explicit, typed mappings, not namespace-wide exemptions.
Usage: unused_i18n_keys_gate.py [repo-root]
"""

import re
import subprocess
import sys
from pathlib import Path

CATALOG = "web/locales"
# Integration-only migration bridge: these five Russian-only labels belong to
# enrollment UI removed by the ongoing Telegram Account refactor. Preserve all
# existing translation values until that owner removes the obsolete texts.
# Do not exempt any English entry, other locale, or unknown namespace suffix.
LEGACY_RUSSIAN_ENROLLMENT_KEYS = {
    "telegram_account.back",
    "telegram_account.cancel",
    "telegram_account.database_key",
    "telegram_account.migrate",
    "telegram_account.owner_username",
}
KEY_LINE = re.compile(r"^web-([A-Za-z][A-Za-z0-9_]*(?:-[A-Za-z0-9_]+)*)\s*=", re.M)
QUOTED_KEY = re.compile(r"""(['"`])([A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z0-9_]+)*)\1""")


def find_problems(root: Path) -> list[str]:
    listed = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z", CATALOG, "web/src"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.split("\0")
    keys: dict[str, set[str]] = {}
    references: set[str] = set()
    for rel in filter(None, listed):
        if rel.startswith(f"{CATALOG}/") and rel.endswith("/web.ftl"):
            catalog = (root / rel).read_text(encoding="utf-8")
            for identifier in KEY_LINE.findall(catalog):
                keys.setdefault(identifier.replace("-", "."), set()).add(rel)
        elif rel.startswith("web/src/") and rel.endswith((".ts", ".tsx")) and not re.search(r"\.(test|spec)\.", rel):
            source = (root / rel).read_text(encoding="utf-8")
            references.update(key for _, key in QUOTED_KEY.findall(source))
    if not keys:
        raise SystemExit(f"FATAL: found no translation keys in {CATALOG}")
    return [
        f"{', '.join(sorted(keys[key]))}: key '{key}' is not referenced from production web/src."
        for key in sorted(keys.keys() - references)
        if not (
            key in LEGACY_RUSSIAN_ENROLLMENT_KEYS
            and keys[key] == {f"{CATALOG}/ru/web.ftl"}
        )
    ]


def main() -> int:
    root = Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve()
    problems = find_problems(root)
    for problem in problems:
        print(f"::error::{problem}")
    if problems:
        return 1
    print("Unused dashboard Fluent keys gate passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
