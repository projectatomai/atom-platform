import concurrent.futures
from pathlib import Path
import tempfile
import unittest

from sync_core import Cursor, DemoPrincipal, IdempotencyConflict, RevisionConflict, SyncStore


class SyncTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "demo.sqlite"
        self.store = SyncStore(self.path)
        self.a = DemoPrincipal("fixture-a")
        self.b = DemoPrincipal("fixture-b")

    def put(self, rid, rev, value, principal=None, key="note-1"):
        return self.store.write(principal or self.a, rid, key, rev, payload=value)

    def test_account_scopes_records_stream_receipts_and_cursors(self):
        a = self.put("1", 0, {"title": "a"})
        self.assertIsNone(self.store.get(self.b, "note-1"))
        self.assertEqual(self.store.pull(self.b).records, ())
        b = self.put("1", 0, {"title": "b"}, self.b)
        stream_a = self.store.pull(self.a)
        stream_b = self.store.pull(self.b)
        self.assertEqual(stream_a.records, (a,))
        self.assertEqual(stream_b.records, (b,))
        self.assertEqual(stream_a.cursor.position, 1)
        self.assertEqual(stream_b.cursor.position, 1)
        with self.assertRaises(ValueError):
            self.store.pull(self.b, stream_a.cursor)

    def test_paginated_replay_resume_order_and_empty_tail(self):
        initial = self.store.pull(self.a).cursor
        one = self.put("1", 0, {"x": 1})
        two = self.put("2", 0, {"x": 2}, key="note-2")
        three = self.put("3", 1, {"x": 3})
        p = self.store.pull(self.a, initial, limit=2)
        self.assertTrue(p.has_more)
        self.assertEqual(p.records, (one, two))
        p2 = SyncStore(self.path).pull(self.a, p.cursor, limit=2)
        self.assertFalse(p2.has_more)
        self.assertEqual(p2.records, (three,))
        self.assertEqual(self.store.pull(self.a, p2.cursor).cursor, p2.cursor)
        self.assertEqual(self.store.pull(self.a, p2.cursor).records, ())

    def test_stale_edits_return_current_and_do_not_increment_feed(self):
        self.put("1", 0, {"x": 1})
        current = self.put("2", 1, {"x": 2})
        with self.assertRaises(RevisionConflict) as ctx:
            self.put("stale", 1, {"x": 3})
        self.assertEqual(ctx.exception.current, current)
        self.assertEqual(self.store.pull(self.a).cursor.position, 2)
        # No receipt for a failed write; the client can rebase under this ID.
        self.assertEqual(self.put("stale", 2, {"x": 3}).revision, 3)

    def test_delete_tombstones_and_no_resurrection(self):
        with self.assertRaises(RevisionConflict):
            self.store.write(self.a, "missing", "note-1", 0, delete=True)
        self.put("1", 0, {"x": 1})
        head = self.store.pull(self.a).cursor
        deleted = self.store.write(self.a, "2", "note-1", 1, delete=True)
        self.assertTrue(deleted.deleted)
        self.assertIsNone(deleted.payload)
        self.assertEqual(self.store.pull(self.a, head).records, (deleted,))
        self.assertEqual(self.store.get(self.a, "note-1"), deleted)
        for expected in (0, 1, 2):
            with self.assertRaises(RevisionConflict):
                self.put("resurrect", expected, {"x": 2})
        self.assertEqual(self.store.write(self.a, "2", "note-1", 1, delete=True), deleted)

    def test_idempotency_persists_and_canonicalizes_key_order(self):
        one = self.put("retry", 0, {"b": 2, "a": 1})
        self.put("2", 1, {"b": 3})
        reopened = SyncStore(self.path)
        self.assertEqual(reopened.write(self.a, "retry", "note-1", 0, payload={"a": 1, "b": 2}), one)
        with self.assertRaises(IdempotencyConflict):
            self.put("retry", 2, {"b": 2})
        self.assertEqual(reopened.pull(self.a).cursor.position, 2)

    def test_concurrent_writers_cannot_both_overwrite_one_revision(self):
        self.put("initial", 0, {"x": 0})
        def f(i):
            try:
                return self.put(f"write-{i}", 1, {"x": i}).revision
            except RevisionConflict:
                return "conflict"
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as ex:
            results = list(ex.map(f, range(4)))
        self.assertEqual(results.count(2), 1)
        self.assertEqual(results.count("conflict"), 3)
        self.assertEqual(self.store.pull(self.a).cursor.position, 2)

    def test_malformed_requests_and_future_cursor(self):
        with self.assertRaises(TypeError):
            self.store.get({"account_id": "fixture-a"}, "note-1")
        with self.assertRaises(ValueError):
            self.put("1", True, {})
        with self.assertRaises(ValueError):
            self.put("1", 0, {"field": float("nan")})
        with self.assertRaises(ValueError):
            self.put("1", 0, {"field": "a" * 65_536})
        with self.assertRaises(ValueError):
            self.store.pull(self.a, limit=101)
        with self.assertRaises(ValueError):
            self.store.pull(self.a, Cursor(self.store.pull(self.a).cursor.account_tag, 1))
        self.assertEqual(self.store.pull(self.a).records, ())

    def test_lost_response_and_restart_after_delete_do_not_reemit_event(self):
        self.put("1", 0, {"body": "draft"})
        self.store.write(self.a, "delete-once", "note-1", 1, delete=True)
        other_process = SyncStore(self.path)
        replay = other_process.write(self.a, "delete-once", "note-1", 1, delete=True)
        self.assertTrue(replay.deleted)
        self.assertEqual(len(other_process.pull(self.a).records), 2)
        self.assertEqual(other_process.pull(self.a).cursor.position, 2)


if __name__ == "__main__":
    unittest.main()
