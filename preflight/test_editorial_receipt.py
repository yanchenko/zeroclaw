"""Exercise the submission boundary for fork and upstream independently."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from editorial_receipt import FORK, UPSTREAM, binding, verify

HERE = Path(__file__).parent


class EditorialReceiptTests(unittest.TestCase):
    def setUp(self):
        self.inputs = dict(title="fix: café".encode(), body=b"Change.\n", repo=FORK,
                           head="a" * 40, base="b" * 40, head_ref="yanchenko:fix",
                           base_ref="master", draft=True)
        self.ids = dict(author_id="author-task", reviewer_id="review-task")
        self.approved = {**binding(**self.inputs), **self.ids, "decision": "GO"}

    def check(self, receipt=None, **changes):
        return verify(json.dumps(self.approved if receipt is None else receipt).encode(),
                      binding(**{**self.inputs, **changes}), **self.ids)

    def test_exact_fork_binding(self):
        self.assertEqual(self.check(), self.approved)
        for key, changed in {
            "title": b"fix: cafe", "body": b"Change.", "head": "c" * 40,
            "base": "c" * 40, "head_ref": "yanchenko:other",
            "base_ref": "ci/base", "draft": False,
        }.items():
            with self.subTest(field=key), self.assertRaises(ValueError):
                self.check(**{key: changed})
        # The same commit names do not approve an upstream publication.
        with self.assertRaises(ValueError):
            self.check(repo=UPSTREAM, template=b"template", metadata=b"{}",
                       template_ref="b" * 40, risk="low")

    def test_independent_go_and_strict_schema_required(self):
        for change in ({"decision": "NO-GO"}, {"reviewer_id": "author-task"},
                       {"reviewer_id": ""}, {"reviewer_id": "unknown-task"},
                       {"author_id": "unknown-task"}, {"draft": 1},
                       {"version": True}, {"version": 2}, {"extra": "value"}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check({**self.approved, **change})
        for field in self.approved:
            missing = {k: v for k, v in self.approved.items() if k != field}
            with self.subTest(missing=field), self.assertRaises(ValueError):
                self.check(missing)
        for invalid_ids in (dict(author_id="same", reviewer_id="same"),
                            dict(author_id="", reviewer_id="review-task")):
            with self.subTest(ids=invalid_ids), self.assertRaises(ValueError):
                verify(json.dumps(self.approved), binding(**self.inputs), **invalid_ids)
        duplicate = json.dumps(self.approved)[:-1] + ', "decision": "GO"}'
        with self.assertRaises(ValueError):
            verify(duplicate, binding(**self.inputs), **self.ids)

    def test_upstream_binding_includes_canonical_metadata_and_risk(self):
        self.inputs.update(repo=UPSTREAM, template=b"live template",
                           metadata=b'{"base":"b","runs":[]}', template_ref="b" * 40,
                           risk="medium")
        self.approved = {**binding(**self.inputs), **self.ids, "decision": "GO"}
        self.assertEqual(self.check(metadata=b'{ "runs": [], "base": "b" }'), self.approved)
        for key, value in {"template": b"live template\n", "template_ref": "c" * 40,
                           "metadata": b'{"base":"b","runs":[1]}', "risk": "high"}.items():
            with self.subTest(field=key), self.assertRaises(ValueError):
                self.check(**{key: value})

    def test_cli_fork_ready_requires_new_receipt(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            title, body, receipt = (root / name for name in ("title", "body", "review"))
            title.write_bytes(self.inputs["title"])
            body.write_bytes(self.inputs["body"])
            receipt.write_text(json.dumps(self.approved))
            args = [sys.executable, str(HERE / "editorial_receipt.py"),
                    "--title", str(title), "--body", str(body), "--repo", FORK,
                    "--head", self.inputs["head"], "--base", self.inputs["base"],
                    "--head-ref", self.inputs["head_ref"], "--base-ref", self.inputs["base_ref"],
                    "--author-id", self.ids["author_id"], "--reviewer-id", self.ids["reviewer_id"]]
            def run(*extra):
                return subprocess.run(args + list(extra), capture_output=True, text=True)
            gate = ("--editorial-receipt", str(receipt))
            self.assertNotEqual(run("--draft").returncode, 0)
            self.assertNotEqual(run("--draft", "--editorial-approved").returncode, 0)
            self.assertEqual(run(*gate, "--draft").returncode, 0)
            self.assertNotEqual(run(*gate).returncode, 0)
            receipt.write_text(json.dumps({**self.approved, "draft": False}))
            self.assertEqual(run(*gate).returncode, 0)


if __name__ == "__main__":
    unittest.main()
