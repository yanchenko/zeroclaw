#!/usr/bin/env python3
"""Run the unused dashboard Fluent key gate against a throwaway repository."""

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("gate", Path(__file__).with_name("unused_i18n_keys_gate.py"))
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)

CATALOGS = {
    "en": "web-nav-home = Home\nweb-status-ok = OK\nweb-status-err = Error\nweb-unused-key = Unused\n",
    "zh": "web-nav-home = 首页\nweb-zh-only = 仅中文\n",
}
PAGE = "t('nav.home'); const states = { ok: 'status.ok', err: 'status.err' }; t(states[state]);\n"


def make_repo(root: Path, catalogs: dict[str, str], page: str) -> None:
    for locale, catalog in catalogs.items():
        path = root / "web/locales" / locale / "web.ftl"
        path.parent.mkdir(parents=True)
        path.write_text(catalog, encoding="utf-8")
    (root / "web/src").mkdir(parents=True)
    (root / "web/src/Page.tsx").write_text(page, encoding="utf-8")
    (root / "web/src/Page.test.tsx").write_text("t('unused.key')", encoding="utf-8")
    (root / "web/Outside.tsx").write_text("t('unused.key')", encoding="utf-8")
    subprocess.run(["git", "init", "-q", str(root)], check=True)
    subprocess.run(["git", "-C", str(root), "add", "web"], check=True)
    (root / "web/src/Untracked.tsx").write_text("t('zh.only')", encoding="utf-8")


class UnusedI18nKeysGateTests(unittest.TestCase):
    def run_gate(self, catalogs: dict[str, str], page: str) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            make_repo(Path(tmp), catalogs, page)
            return gate.find_problems(Path(tmp))

    def test_command_exits_1_and_prints_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            make_repo(Path(tmp), CATALOGS, PAGE)
            result = subprocess.run([sys.executable, SPEC.origin, tmp], capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("key 'unused.key' is not referenced", result.stdout)

    def test_reports_unreferenced_keys_from_every_locale_excluding_tests(self):
        problems = self.run_gate(CATALOGS, PAGE)
        self.assertEqual(len(problems), 2, problems)
        self.assertIn("key 'unused.key' is not referenced", problems[0])
        self.assertIn("key 'zh.only' is not referenced", problems[1])

    def test_passes_when_every_key_has_a_production_reference(self):
        self.assertEqual(self.run_gate(CATALOGS, PAGE + "t('unused.key'); const k = 'zh.only';"), [])

    def test_unknown_suffix_is_not_exempted_by_a_dynamic_prefix(self):
        catalogs = {**CATALOGS, "en": CATALOGS["en"] + "web-status-ghost = Ghost\n"}
        problems = self.run_gate(catalogs, PAGE + "t('unused.key'); t('zh.only');")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("key 'status.ghost' is not referenced", problems[0])

    def test_integration_legacy_enrollment_exception_is_only_exact_russian_keys(self):
        catalogs = {
            "en": "web-nav-home = Home\n",
            "ru": "web-telegram_account-back = Назад\n",
        }
        self.assertEqual(self.run_gate(catalogs, "t('nav.home');"), [])
        catalogs["en"] += "web-telegram_account-back = Back\n"
        catalogs["ru"] += "web-telegram_account-unexpected = Новое\n"
        problems = self.run_gate(catalogs, "t('nav.home');")
        self.assertEqual(len(problems), 2, problems)
        self.assertTrue(any("telegram_account.back" in p for p in problems))
        self.assertTrue(any("telegram_account.unexpected" in p for p in problems))

    def test_fails_loudly_when_no_catalog_keys_exist(self):
        with self.assertRaisesRegex(SystemExit, "found no translation keys"):
            self.run_gate({"en": "# No messages"}, PAGE)


if __name__ == "__main__":
    unittest.main()
