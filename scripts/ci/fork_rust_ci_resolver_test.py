#!/usr/bin/env python3
"""Exercise the trusted fork resolver without running Cargo or PR code."""

import base64
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest
from unittest.mock import patch


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/fork-rust-ci.yml"
RESOLVER = textwrap.dedent(WORKFLOW.read_text().split("python3 - <<'PY'\n", 1)[1].split("\n          PY\n", 1)[0])
REPO = "yanchenko/zeroclaw"
HEAD = "a" * 40
BASE = "b" * 40
TOOL = "crates/zeroclaw-tools/src/channel_capabilities.rs"
TOOL_TEST = ["zeroclaw-tools", "lib", "channel_capabilities::"]
BOT_TEST = [
    "zeroclaw-channels", "lib",
    "telegram::tests::telegram_native_poll_private_peer_policy_uses_one_snapshot_and_rechecks_denial",
]
ACCOUNT_TEST = [
    "zeroclaw-channels", "lib",
    "telegram_account::tests::ordinary_account_poll_readiness_is_exact_known_block_or_unknown",
]
WASM_FILES = [
    "crates/zeroclaw-plugins/tests/channel_plugin_e2e.rs",
    "crates/zeroclaw-plugins/tests/fixtures/channel-fixture/src/lib.rs",
    TOOL,
]
WASM_TEST = ["zeroclaw-plugins", "crate-test", "channel_plugin_e2e"]


class ForkResolverTests(unittest.TestCase):
    def resolve(self, files, source=None, *, raw=None):
        pr = {
            "number": 1, "state": "open", "draft": True, "changed_files": len(files),
            "head": {"sha": HEAD, "ref": "feature/example", "repo": {"full_name": REPO}},
            "base": {"sha": BASE, "ref": "master", "repo": {"full_name": REPO}},
        }
        contents_path = f"repos/{REPO}/contents/{TOOL}?ref={HEAD}"

        def github_api(args):
            if args == ["gh", "api", f"repos/{REPO}/pulls/1"]:
                return json.dumps(pr).encode()
            if args == ["gh", "api", "--paginate", "--slurp", f"repos/{REPO}/pulls/1/files?per_page=100"]:
                return json.dumps([[{"filename": file} for file in files]]).encode()
            if args == ["gh", "api", contents_path]:
                if source is None and raw is None:
                    raise subprocess.CalledProcessError(1, args)
                payload = raw if raw is not None else {
                    "type": "file", "path": TOOL, "encoding": "base64",
                    "size": len(source.encode()),
                    "content": base64.encodebytes(source.encode()).decode(),
                }
                return json.dumps(payload).encode()
            self.fail(f"Unexpected API request: {args}")

        with tempfile.TemporaryDirectory() as temp:
            event = Path(temp) / "event.json"
            output = Path(temp) / "output"
            event.write_text(json.dumps({"inputs": {"pr": "1"}}))
            with patch.dict(os.environ, {
                "REPO": REPO,
                "GITHUB_EVENT_PATH": str(event),
                "GITHUB_EVENT_NAME": "workflow_dispatch",
                "GITHUB_OUTPUT": str(output),
                "GITHUB_WORKFLOW_SHA": "",
            }, clear=True), patch("subprocess.check_output", side_effect=github_api), contextlib.redirect_stdout(io.StringIO()):
                exec(compile(RESOLVER, str(WORKFLOW), "exec"), {})
            result = dict(line.split("=", 1) for line in output.read_text().splitlines())

        return json.loads(result["plan"])

    def test_consumer_only_tool_does_not_select_an_empty_module(self):
        plan = self.resolve([TOOL], "pub struct ChannelCapabilitiesTool;\n// #[test]\n")
        self.assertEqual(plan["tests"], sorted([BOT_TEST, ACCOUNT_TEST]))
        self.assertIn("channel-capability-discovery", plan["profiles"])

    def test_wasm_change_runs_standalone_tool_and_consumer_tests(self):
        source = textwrap.dedent("""
            #[cfg(test)]
            mod tests {
                #[tokio::test]
                async fn plugin_discovery_refuses_unbound_or_retired_routes() {}
            }
        """)
        plan = self.resolve(WASM_FILES, source)
        self.assertEqual(plan["tests"], sorted([BOT_TEST, ACCOUNT_TEST, WASM_TEST, TOOL_TEST]))

    def test_plain_test_attribute_is_selected_without_a_branch_hint(self):
        plan = self.resolve([TOOL], "#[cfg(test)]\nmod tests {\n    #[test]\n    fn test_scoped_tool() {}\n}")
        self.assertIn(TOOL_TEST, plan["tests"])

    def test_unavailable_source_fails_closed(self):
        with self.assertRaises(subprocess.CalledProcessError):
            self.resolve(WASM_FILES)

    def test_invalid_source_fails_closed(self):
        with self.assertRaises(ValueError):
            self.resolve(WASM_FILES, raw={
                "type": "file", "path": TOOL, "encoding": "base64", "content": "!", "size": 1,
            })

    def test_unrelated_wasm_change_does_not_inspect_tool_source(self):
        plan = self.resolve(WASM_FILES[:2])
        self.assertEqual(plan["tests"], [WASM_TEST])


if __name__ == "__main__":
    unittest.main()
