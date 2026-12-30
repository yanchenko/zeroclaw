#!/usr/bin/env python3
"""Source-backed fixture checks; no network, provider, source mutation or PR operations."""
import copy
import os
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
import live_snapshot as live

PIN = "21873db6e76ec43ad8bb5e5b5f177b20592e1461"


class SnapshotTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        repo = Path(os.environ["ZEROCLAW_FIXTURE_REPO"])
        cls.rows, cls.sources = live.capture(repo, PIN)
        cls.now = datetime(2026, 12, 30, tzinfo=timezone.utc)
        cls.inventory = {"repo": live.FORK, "complete": True,
                         "observed_at": cls.now.isoformat(), "prs": []}
        cls.manifest = live.make_manifest(PIN, cls.rows, cls.inventory, cls.now.isoformat(), cls.now)
        files = {row["path"]: row for row in cls.rows}
        def evidence(path, lo, hi):
            return {"path": path, "blob_sha": files[path]["blob_sha"],
                    "first_line": lo, "last_line": hi}
        cls.proposal = {"snapshot_id": cls.manifest["snapshot_id"], "base_sha": PIN,
                        "scope": live.SCOPE, "decision": "proposal",
                        "candidate_id": "unknown-tool-redundant-smoke",
                        "changed_paths": [live.TEST_PATHS[0]],
                        "evidence": [evidence(live.TEST_PATHS[0], 151, 169),
                                     evidence(live.TEST_PATHS[1], 74, 87)],
                        "retained_contract": "Same unknown-tool recovery with exact error and result assertions",
                        "planned_checks": ["integration::agent_robustness::agent_handles_nonexistent_tool_gracefully"],
                        "reason": "One scope and exact source evidence; inventory is synthetic for fixture only"}

    def verify(self, proposal=None, inventory=None, manifest=None, upstream_sha=PIN, upstream_observed_at=None):
        return live.verify_proposal(proposal or self.proposal, manifest or self.manifest,
                                    inventory or self.inventory, upstream_sha, upstream_observed_at or self.now.isoformat(), self.now)

    def test_actual_git_objects_and_positive_fixture(self):
        self.assertEqual(len(self.rows), len(live.PATHS))
        self.assertLessEqual(sum(r["bytes"] for r in self.rows), live.MAX_BYTES)
        self.assertIn(b"e2e_unknown_tool_recovery", self.sources[live.TEST_PATHS[0]])
        self.assertIn(b"agent_handles_nonexistent_tool_gracefully", self.sources[live.TEST_PATHS[1]])
        self.assertTrue(self.verify())

    def test_wrong_sha(self):
        with self.assertRaises(ValueError):
            self.verify(proposal=dict(self.proposal, base_sha="a" * 40))

    def test_two_paths(self):
        with self.assertRaises(ValueError):
            self.verify(proposal=dict(self.proposal, changed_paths=list(live.TEST_PATHS)))

    def test_wrong_blob(self):
        proposal = copy.deepcopy(self.proposal)
        proposal["evidence"][0]["blob_sha"] = "b" * 40
        with self.assertRaises(ValueError):
            self.verify(proposal=proposal)

    def test_line_range(self):
        proposal = copy.deepcopy(self.proposal)
        proposal["evidence"][0]["last_line"] = 999999
        with self.assertRaises(ValueError):
            self.verify(proposal=proposal)

    def test_stale_and_partial_inventory(self):
        for inventory in (dict(self.inventory, complete=False),
                          dict(self.inventory, observed_at=(self.now-timedelta(minutes=16)).isoformat())):
            with self.subTest(inventory=inventory), self.assertRaises(ValueError):
                self.verify(inventory=inventory)

    def test_existing_pr_overlap(self):
        inventory = dict(self.inventory, prs=[{"number": 1, "title": "other test changes",
                         "head_sha": "a"*40, "paths": [live.TEST_PATHS[0]]}])
        with self.assertRaises(ValueError):
            self.verify(inventory=inventory)

    def test_command_injection_is_not_test_identifier(self):
        with self.assertRaises(ValueError):
            self.verify(proposal=dict(self.proposal, planned_checks=["cargo test; git push"]))

    def test_manifest_tamper(self):
        with self.assertRaises(ValueError):
            self.verify(manifest=dict(self.manifest, scope="fake"))

    def test_missing_source_comparison(self):
        with self.assertRaises(ValueError):
            self.verify(proposal=dict(self.proposal, evidence=self.proposal["evidence"][:1]))

    def test_duplicate_evidence_range(self):
        proposal = dict(self.proposal, evidence=[self.proposal["evidence"][0]] * 2)
        with self.assertRaises(ValueError):
            self.verify(proposal=proposal)

    def test_changed_or_stale_upstream(self):
        with self.assertRaises(ValueError):
            self.verify(upstream_sha="a" * 40)
        with self.assertRaises(ValueError):
            self.verify(upstream_observed_at=(self.now-timedelta(minutes=16)).isoformat())


if __name__ == "__main__":
    unittest.main()
