#!/usr/bin/env python3
"""Exercise the actual trusted fork workflow's resolver and web recipe, without CI/network."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest

WORKFLOW = (
    Path(__file__).resolve().parents[2] / ".github/workflows/fork-rust-ci.yml"
).read_text()
SHA = "a" * 40
COVERAGE_FILE = "scripts/test-suite-coverage.test.mjs"
LEGACY = (
    "test:logic", "test:permissions", "test:config-draft-save-all",
    "test:contexts", "test:sops", "test:sop-editor", "test:voice",
    "test:auth", "test:canvas",
)


def region(start, end):
    return textwrap.dedent(WORKFLOW[WORKFLOW.index(start):WORKFLOW.index(end)])


def plan(files, ref="fix/web", *, tier="fast"):
    # Keep this tied to the actual resolver, as the existing consumer-target
    # harness does; do not duplicate its selection logic in the test.
    src = region("          files = sorted(", "          # The policy commit")
    env = {
        "rows": [f if isinstance(f, dict) else {"filename": f} for f in files],
        "p": {"head": {"ref": ref}}, "tier": tier, "re": re,
    }
    exec(compile(src, "actual resolver", "exec"), env)
    return env


def recipe():
    marker = "      - name: Validate exact Draft web suite\n"
    if marker not in WORKFLOW:
        raise AssertionError("missing generic web-suite recipe")
    step = WORKFLOW.split(marker, 1)[1].split("\n      - ", 1)[0]
    return textwrap.dedent(step.split("        run: |\n", 1)[1])


class ResolverTests(unittest.TestCase):
    def test_real_pure_web_changes(self):
        cases = [
            ["web/src/components/SessionPicker.tsx", "web/src/contexts/contextMeter.dom.test.ts"],
            ["web/src/lib/i18n.ts", "web/src/pages/AgentChat.tsx", "web/src/pages/chatUrlPrompt.dom.test.ts"],
            ["web/public/logo.svg"],
            [{"filename": "docs/logo.md", "previous_filename": "web/public/logo.svg"}],
        ]
        for files in cases:
            with self.subTest(files=files):
                result = plan(files)
                self.assertEqual(result["lanes"], ["format", "web-suite"])
                self.assertEqual(result["plan"]["packages"], [])
                self.assertEqual(result["plan"]["tests"], [])

    def test_real_mixed_ci_changes(self):
        for files in [
            [".github/workflows/ci.yml", "docs/book/src/developing/web.md",
             "web/package.json", "web/scripts/test-suite-coverage.test.mjs"],
            [".github/workflows/ci.yml", "web/eslint.config.mjs",
             "web/package-lock.json", "web/package.json"],
            ["web/src/pages/Dashboard.tsx", "crates/zeroclaw-config/src/schema.rs"],
            ["web/src/components/sections/FieldForm.tsx"],
        ]:
            with self.subTest(files=files):
                result = plan(files)
                self.assertEqual(result["lanes"], ["format", "fast", "web-suite"])
                self.assertTrue(result["plan"]["packages"])

    def test_unchanged_nonweb_and_specialized_onboarding(self):
        for files, ref, expected in [
            (["docs/book/topic.md"], "docs/foo", ["format"]),
            (["crates/zeroclaw-config/src/schema.rs"], "fix/config", ["format", "fast"]),
            ([".github/workflows/ci.yml"], "ci/workflow", ["format", "fast"]),
            (["crates/zeroclaw-telegram-account-native/src/web_onboarding.rs",
              "web/src/components/TelegramAccountOnboarding.tsx"],
             "telegram-account-web", ["format", "fast", "web"]),
        ]:
            with self.subTest(files=files):
                self.assertEqual(plan(files, ref)["lanes"], expected)
        self.assertNotIn("web-suite", plan(["web/package.json"], tier="full")["lanes"])

    def test_exact_activation_pr_routes_alias_cli_to_own_binary(self):
        # #125 head 13017ad: the actual hosted failure was alias_cli:: in
        # src/lib.rs (0/202); its six tests live under src/main.rs instead.
        files = [
            "crates/zeroclaw-config/src/alias_refs.rs",
            "crates/zeroclaw-config/src/schema.rs",
            "crates/zeroclaw-gateway/src/api_config.rs",
            "crates/zeroclaw-gateway/src/api_sections.rs",
            "crates/zeroclaw-runtime/src/quickstart/mod.rs",
            "crates/zeroclaw-runtime/src/rpc/dispatch.rs",
            "docs/book/src/architecture/config-lifecycle.md",
            "src/alias_cli/mod.rs",
        ]
        result = plan(files, "fix/channel-draft-defaults")
        self.assertEqual(result["lanes"], ["format", "fast"])
        self.assertEqual(result["plan"]["packages"], [
            "zeroclaw", "zeroclaw-config", "zeroclaw-gateway", "zeroclaw-runtime",
        ])
        self.assertEqual(result["plan"]["tests"], [
            ("zeroclaw", "bin", "alias_cli::"),
            ("zeroclaw-config", "lib", "alias_refs::"),
            ("zeroclaw-config", "lib", "schema::"),
            ("zeroclaw-gateway", "lib", "api_config::"),
            ("zeroclaw-gateway", "lib", "api_sections::"),
            ("zeroclaw-runtime", "lib", "quickstart::"),
            ("zeroclaw-runtime", "lib", "rpc::"),
        ])
        self.assertIn('bin) [[ "$pkg" == zeroclaw && "$target" == alias_cli:: ]] || exit 2; fast_test zeroclaw --bin zeroclaw "$target";;', WORKFLOW)

    def test_receipt_changes_with_lane_and_policy(self):
        result = plan(["web/src/pages/AgentChat.tsx"])
        src = region("          # The policy commit", "          def receipt_api(")
        repo = "yanchenko/zeroclaw"

        def digest(policy, lanes):
            scope = dict(
                result, lanes=lanes, repo=repo, json=json, hashlib=hashlib,
                os=type("Env", (), {"environ": {
                    "GITHUB_WORKFLOW_SHA": policy,
                    "GITHUB_REPOSITORY_ID": "123",
                    "GITHUB_WORKFLOW_REF": f"{repo}/.github/workflows/fork-rust-ci.yml@refs/heads/master",
                }})(),
                p={"base": {"ref": "base", "repo": {"id": 123}},
                   "head": {"ref": "head", "repo": {"id": 123}}},
                pr=127, sha=SHA, base="b" * 40, draft=True,
                hexsha=lambda value: isinstance(value, str) and bool(re.fullmatch("[0-9a-f]{40}", value)),
            )
            with contextlib.redirect_stdout(io.StringIO()):
                exec(compile(src, "actual receipt", "exec"), scope)
            return scope["receipt"]

        receipt = digest("c" * 40, result["lanes"])
        self.assertRegex(receipt, "^[a-f0-9]{64}$")
        self.assertNotEqual(receipt, digest("d" * 40, result["lanes"]))
        self.assertNotEqual(receipt, digest("c" * 40, ["format", "fast"]))
        self.assertLessEqual(len(f"fast success (bbbbbbbb): {result['coverage']}; receipt-v1:{receipt}"), 140)
        self.assertIn("*(f'test ({lane})' for lane in lanes)", WORKFLOW)


class RecipeTests(unittest.TestCase):
    def run_recipe(self, scripts, *, marker=False, tracked=False, chromium=True, expected=SHA):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            web = root / "web"
            web.mkdir()
            (web / "package.json").write_text(json.dumps({"scripts": scripts}))
            if marker:
                (web / "scripts").mkdir()
                (web / COVERAGE_FILE).write_text("// never execute candidate code\n")
            node = shutil.which("node")
            self.assertIsNotNone(node, "recipe test requires Node")
            (bin_dir / "node").symlink_to(node)

            def mock(name, body):
                path = bin_dir / name
                path.write_text("#!/bin/bash\nset -eu\n" + body + "\n")
                path.chmod(0o755)

            mock("git", """
case "$*" in
  "rev-parse HEAD") printf '%s\\n' "$ACTUAL";;
  "ls-files --error-unmatch -- web/scripts/test-suite-coverage.test.mjs")
    [[ "$TRACKED" == yes ]];;
  *) exit 97;;
esac
""")
            for command in ("npm", "cargo", "sudo"):
                mock(command, f'printf "%s|%s|%s\\n" "{command}" "$*" "${{REQUIRE_CHROMIUM:-}}" >>"$TRACE"')
            if chromium:
                mock("chromium", "exit 0")
            trace = root / "trace"
            result = subprocess.run(
                ["/bin/bash", "-c", recipe()], cwd=root, text=True, capture_output=True,
                env={"PATH": str(bin_dir), "HOME": tmp, "EXPECTED": expected,
                     "ACTUAL": SHA, "TRACKED": "yes" if tracked else "no",
                     "TRACE": str(trace), "REQUIRE_CHROMIUM": "1"},
            )
            commands = trace.read_text().splitlines() if trace.exists() else []
            return result, commands

    @staticmethod
    def legacy_scripts():
        return {**{name: "mock-test" for name in LEGACY},
                "pretest": "npm run pretest:contexts && node --experimental-strip-types --test src/contexts/turnStream.logic.test.ts",
                "pretest:contexts": "mock-context-DOM"}

    def test_legacy_context_dom_suite_and_optional_lint(self):
        result, commands = self.run_recipe({**self.legacy_scripts(), "lint": "eslint src"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(commands, [
            "npm|ci --ignore-scripts|1", "npm|run lint|1", "cargo|web check|1",
            *(f"npm|run {name}|1" for name in LEGACY),
        ])

    def test_real_npm_invokes_context_pretest_once(self):
        # This is a harmless real npm package, not a mocked assumption about
        # colon-qualified script lifecycle names. Running test:contexts must
        # execute its pretest:contexts automatically before the test itself.
        npm = shutil.which("npm")
        self.assertIsNotNone(npm, "lifecycle verification requires npm")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "package.json").write_text(json.dumps({
                "scripts": {
                    "pretest:contexts": "printf 'context-pre\\n'",
                    "test:contexts": "printf 'context-test\\n'",
                }
            }))
            result = subprocess.run(
                [npm, "--offline", "run", "test:contexts"], cwd=root,
                text=True, capture_output=True,
                env={**os.environ, "HOME": tmp, "npm_config_cache": str(root / "npm-cache"),
                     "npm_config_update_notifier": "false"},
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            markers = [line for line in result.stdout.splitlines()
                       if line in {"context-pre", "context-test"}]
            self.assertEqual(markers, ["context-pre", "context-test"])

    def test_canonical_manifest_runs_npm_test_once_without_legacy_commands(self):
        result, commands = self.run_recipe(
            {"pretest": f"node --test {COVERAGE_FILE}", "test": "mock-all"},
            marker=True, tracked=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(commands, ["npm|ci --ignore-scripts|1", "cargo|web check|1", "npm|test|1"])

    def test_ambiguous_manifests_fail_before_install(self):
        legacy = self.legacy_scripts()
        missing_context = {**legacy}
        missing_context.pop("pretest:contexts")
        for scripts, marker, tracked in [
            ({"pretest": f"node --test {COVERAGE_FILE}", "test": "mock-all"}, False, False),
            (legacy, True, True),
            (legacy, True, False),
            (missing_context, False, False),
            ({**legacy, "lint": ""}, False, False),
        ]:
            with self.subTest(scripts=scripts, marker=marker, tracked=tracked):
                result, commands = self.run_recipe(scripts, marker=marker, tracked=tracked)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(commands, [])

    def test_chromium_and_exact_head_are_required(self):
        result, commands = self.run_recipe(self.legacy_scripts(), chromium=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(command.startswith("npm|run test:") for command in commands))
        result, commands = self.run_recipe(self.legacy_scripts(), expected="b" * 40)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(commands, [])


if __name__ == "__main__":
    unittest.main()
