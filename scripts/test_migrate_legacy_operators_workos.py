"""Tests for migrate-legacy-operators-workos.py. No database, no network."""

import contextlib
import importlib.util
import io
import json
import os
import socket
import tempfile
import types
import unittest
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location(
    "migrate", os.path.join(HERE, "migrate-legacy-operators-workos.py")
)
migrate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(migrate)


def operator(email, **extra):
    return {"operator_id": str(uuid.uuid4()), "email": email, **extra}


class MigrationScriptTest(unittest.TestCase):
    def setUp(self):
        def refuse(*_args, **_kwargs):
            raise AssertionError("network access attempted")

        self._connect = socket.socket.connect
        socket.socket.connect = refuse

    def tearDown(self):
        socket.socket.connect = self._connect

    def test_plan_actions(self):
        plan = migrate.build_plan(
            [
                operator("A@Example.com"),
                operator("dup@example.com"),
                operator("DUP@example.com"),
                operator(None),
                operator("gone@example.com", deactivated=True),
                operator("linked@example.com", workos_user_id="user_01"),
            ]
        )
        self.assertEqual(
            [p["action"] for p in plan],
            [
                "migrate",
                "manual_review",
                "manual_review",
                "manual_review",
                "skip_deactivated",
                "already_linked",
            ],
        )
        self.assertEqual(plan[0]["email"], "a@example.com")
        self.assertEqual(plan[0]["steps"][-1], "null_legacy_hash")

    def test_no_hash_is_read_or_emitted(self):
        selected = migrate.QUERY.split("FROM operators")[0]
        self.assertNotIn("password_hash", selected)
        plan = migrate.build_plan([operator("a@example.com", password_hash="deadbeef")])
        self.assertNotIn("deadbeef", json.dumps(plan))

    def test_query_is_read_only_and_keeps_the_password_off_argv(self):
        seen = {}

        def fake_run(argv, env, **_kwargs):
            seen.update(argv=argv, env=env)
            return types.SimpleNamespace(returncode=0, stdout="[]", stderr="")

        url = "postgres://app:s3cr%40t@db.example:6543/anseo?sslmode=require"
        self.assertEqual(migrate.load_operators(url, run=fake_run), [])
        self.assertNotIn("s3cr", " ".join(seen["argv"]))
        self.assertEqual(seen["env"]["PGPASSWORD"], "s3cr@t")
        self.assertEqual(seen["env"]["PGSSLMODE"], "require")
        self.assertIn("default_transaction_read_only=on", seen["env"]["PGOPTIONS"])

    def test_hashes_are_nulled_only_for_verified_rows(self):
        verified = {**operator("a@x"), "workos_user_id": "user_A1", "verified": True}
        pending = {**operator("b@x"), "workos_user_id": "user_B2", "verified": "yes"}
        sql = migrate.null_sql([verified, pending])
        self.assertIn(verified["operator_id"], sql)
        self.assertNotIn(pending["operator_id"], sql)
        self.assertNotIn("password_hash", migrate.link_sql([verified]))
        self.assertEqual(migrate.null_sql([pending]), "")

    def test_hostile_identifiers_are_rejected(self):
        for bad in ["user_1'; DROP TABLE operators;--", "org_1", ""]:
            with self.assertRaises(ValueError):
                migrate.link_sql([{**operator("a@x"), "workos_user_id": bad}])
        with self.assertRaises(ValueError):
            migrate.link_sql([{"operator_id": "1 OR 1=1", "workos_user_id": "user_1"}])

    def test_command_line_defaults_to_a_dry_run_plan(self):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as handle:
            json.dump([operator("a@example.com")], handle)
        self.addCleanup(os.unlink, handle.name)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(migrate.main(["--input", handle.name]), 0)
        report = json.loads(out.getvalue())
        self.assertTrue(report["dry_run"])
        self.assertEqual(report["summary"], {"migrate": 1})


if __name__ == "__main__":
    unittest.main()
