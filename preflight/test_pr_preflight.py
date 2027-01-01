"""Regression fixtures from the concise public typing submissions."""
import copy
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from editorial_receipt import UPSTREAM, binding
from pr_preflight import check, digest

HERE = Path(__file__).parent
FIXTURES = HERE / "fixtures"


class PreflightTests(unittest.TestCase):
    def setUp(self):
        self.template = (FIXTURES / "template.md").read_bytes()
        self.body = (FIXTURES / "13922.md").read_bytes()
        self.meta = json.loads((FIXTURES / "13922.json").read_bytes())

    def check(self, body=None, meta=None, template=None, **overrides):
        data = self.meta if meta is None else meta
        args = dict(head=data["head"], base=data["base"], draft=data["draft"],
                    risk="low", template_ref=data["template_ref"])
        args.update(overrides)
        return check(self.body if body is None else body,
                     self.template if template is None else template, data, **args)

    def assert_error(self, fragment, *args, **kwargs):
        errors, _ = self.check(*args, **kwargs)
        self.assertTrue(any(fragment in e for e in errors), errors)

    def test_actual_concise_parent_and_stacked_submission(self):
        self.assertEqual(self.check(), ([], []))
        body = (FIXTURES / "13923.md").read_bytes()
        meta = json.loads((FIXTURES / "13923.json").read_bytes())
        self.assertEqual(self.check(body, meta), ([], []))
        self.assert_error("must remain Draft", body, {**meta, "draft": False})
        changed = copy.deepcopy(meta)
        changed["stacked_parent"]["compare"]["merge_base"] = "1" * 40
        self.assert_error("actual ancestor comparison", body, changed)
        bad_link = body.replace(meta["head"].encode(), b"1" * 40)
        self.assert_error("exact parent-to-child review URL", bad_link, meta)
        missing = body.replace(b"Depends on #13922", b"Related #13922")
        self.assert_error("exact upstream dependency reference", missing, meta)

    def test_missing_required_section_or_unanswered_field(self):
        no_security = self.body.split(b"## Security")[0] + b"## Compatibility\n- Backward compatible? Yes."
        self.assert_error("Missing/empty section: security", no_security)
        placeholder = self.body.replace(b"One bot and two authorized chats.", b"TBD")
        self.assert_error("Manual A/B missing setup", placeholder)
        self.assert_error("Private local path", self.body + b"\nChecked /Users/alex/private/test.log")
        self.assert_error("Generated attribution", self.body + b"\nCreated with Claude Code")
        self.assert_error("explicit Yes/No", self.body.replace(b"Backward compatible? Yes.", b"Backward compatible? Yes/No"))

    def test_ci_claims_have_actual_conclusion_tier_and_revision(self):
        pending = copy.deepcopy(self.meta)
        pending["runs"][0]["state"] = "pending"
        self.assert_error("success claim disagrees", meta=pending)
        pending["runs"][0].update(head=self.meta["head"], base=self.meta["base"])
        prefix = self.body.replace(
            b"[Fork fast CI](https://github.com/yanchenko/zeroclaw/actions/runs/52938801650) passed on `acb0c10d`",
            b"Fork fast CI passed: [run](https://github.com/yanchenko/zeroclaw/actions/runs/52938801650)")
        self.assert_error("success claim disagrees", prefix, pending)
        self.assert_error("called full/upstream", prefix.replace(b"Fork fast CI", b"Upstream full CI"), pending)
        historical_prefix = prefix.replace(b"CI passed:", b"CI passed on `acb0c10d`:")
        self.assertEqual(self.check(historical_prefix), ([], []))
        self.assert_error("called full/upstream", self.body.replace(b"Fork fast CI", b"Upstream full CI"))
        self.assert_error("not identified as historical", self.body.replace(b"passed on `acb0c10d`", b"passed on current head"))
        self.assert_error("missing resolved base", meta={**self.meta, "runs": [{**self.meta["runs"][0], "base": None}]})
        self.assert_error("No independently fetched metadata", meta={**self.meta, "runs": []})
        self.assert_error("Current revision claim", self.body.replace(b"current `380cf21`", b"current `acb0c10d`"))

    def test_linked_job_needs_its_own_conclusion_and_bare_links_work(self):
        body = self.body.replace(b"runs/52938801650)", b"runs/52938801650/job/163899831668)")
        self.assert_error("job 163899831668", body)
        meta = copy.deepcopy(self.meta)
        meta["runs"][0]["job_id"] = 163899831668
        self.assertEqual(self.check(body, meta), ([], []))
        meta["runs"][0]["state"] = "skipped"
        self.assert_error("success claim disagrees", body, meta)
        bare = self.body.replace(b"[Fork fast CI](https://github.com/yanchenko/zeroclaw/actions/runs/52938801650)", b"https://github.com/yanchenko/zeroclaw/actions/runs/52938801650")
        self.assertEqual(self.check(bare), ([], []))

    def test_honest_pending_and_na_do_not_block(self):
        new = copy.deepcopy(self.meta)
        new["runs"][0].update(head=self.meta["head"], base=self.meta["base"], state="pending")
        body = self.body.replace(b"passed on `acb0c10d`", b"is pending on `380cf21`")
        self.assertEqual(self.check(body, new), ([], []))
        start = self.body.index(b"- **Reviewer testing requested?**")
        end = self.body.index(b"### How I tested")
        body = self.body[:start] + b"- **Reviewer testing requested?** N/A - focused automated checks cover the contract.\n\n" + self.body[end:]
        self.assertEqual(self.check(body), ([], []))
        body = body.replace(b"[Fork fast CI](https://github.com/yanchenko/zeroclaw/actions/runs/52938801650) passed on `acb0c10d`", b"CI unavailable; exact current command output below")
        self.assertEqual(self.check(body, {**self.meta, "runs": []}), ([], []))

    def test_current_base_and_template_are_rechecked(self):
        self.assert_error("head/base differs", base="1" * 40)
        self.assert_error("head/base differs", head="1" * 40)
        self.assert_error("template revision/hash differs", template=self.template + b"\n")
        changed = self.template + b"\n## Additional required proof\n"
        self.assert_error("Missing/empty section: additional required proof", meta={**self.meta, "template_sha256": digest(changed)}, template=changed)

    def test_editorial_receipt_cli_and_changed_body(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            title = directory / "title.txt"
            title.write_bytes(b"feat(telegram): scope typing action")
            body = directory / "body.md"
            body.write_bytes(self.body)
            review = directory / "editorial.json"
            receipt = directory / "receipt.json"
            metadata = FIXTURES / "13922.json"
            approved = binding(title=title.read_bytes(), body=self.body, repo=UPSTREAM,
                               head=self.meta["head"], base=self.meta["base"],
                               head_ref="yanchenko:telegram-typing", base_ref="master",
                               draft=False, template=self.template,
                               metadata=metadata.read_bytes(), template_ref=self.meta["template_ref"],
                               risk="low")
            approved.update(author_id="author", reviewer_id="reviewer", decision="GO")
            review.write_text(json.dumps(approved))
            args = [sys.executable, str(HERE / "pr_preflight.py"),
                    "--title", str(title), "--body", str(body),
                    "--template", str(FIXTURES / "template.md"),
                    "--metadata", str(metadata), "--head", self.meta["head"],
                    "--base", self.meta["base"], "--template-ref", self.meta["template_ref"],
                    "--repo", UPSTREAM, "--head-ref", "yanchenko:telegram-typing",
                    "--base-ref", "master", "--author-id", "author", "--reviewer-id", "reviewer",
                    "--risk", "low"]
            def run(*extra):
                return subprocess.run(args + list(extra), capture_output=True, text=True)
            gate = ("--editorial-receipt", str(review))
            self.assertNotEqual(run().returncode, 0)
            self.assertNotEqual(run("--editorial-approved").returncode, 0)
            self.assertNotEqual(run(*gate, "--editorial-approved").returncode, 0)
            result = run(*gate)
            self.assertEqual(result.returncode, 0, result.stderr)
            receipt.write_text(result.stdout)
            self.assertNotEqual(run("--verify", str(receipt)).returncode, 0)
            verify = (*gate, "--verify", str(receipt))
            self.assertEqual(run(*verify).returncode, 0)
            self.assertEqual(run(*verify).returncode, 0)
            # Matching GO must not authorize a non-master or mixed upstream snapshot.
            with self.subTest("non-master base"):
                review.write_text(json.dumps({**approved, "base_ref": "other-branch"}))
                self.assertNotEqual(run(*gate, "--base-ref", "other-branch").returncode, 0)
            with self.subTest("template not from current master"):
                stale_meta = directory / "stale.json"
                stale_ref = "c" * 40
                stale_meta.write_text(json.dumps({**self.meta, "template_ref": stale_ref}))
                canonical = json.dumps(json.loads(stale_meta.read_bytes()), sort_keys=True,
                                       separators=(",", ":"), ensure_ascii=False).encode()
                stale_review = {**approved, "template_ref": stale_ref,
                                "metadata_sha256": digest(canonical)}
                review.write_text(json.dumps(stale_review))
                self.assertNotEqual(run(*gate, "--metadata", str(stale_meta),
                                        "--template-ref", stale_ref).returncode, 0)
            review.write_text(json.dumps(approved, indent=2))
            self.assertEqual(run(*gate).returncode, 0)
            self.assertNotEqual(run(*verify).returncode, 0)
            review.write_text(json.dumps(approved))
            title.write_bytes(title.read_bytes() + b"!")
            self.assertNotEqual(run(*verify).returncode, 0)
            title.write_bytes(b"feat(telegram): scope typing action")
            body.write_bytes(self.body + b"\nA revised sentence.\n")
            self.assertNotEqual(run(*verify).returncode, 0)



if __name__ == "__main__":
    unittest.main()
