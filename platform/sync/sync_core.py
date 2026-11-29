"""Local SQLite contract prototype. No transport, authentication, or real data."""

from __future__ import annotations
from contextlib import closing
from dataclasses import asdict, dataclass
import hashlib
import json
import re
import sqlite3
from typing import Any

_KEY = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:-]{0,119}\Z")
_MAX_DEMO_PAYLOAD = 65_536
_MAX_SQLITE_INT = 2**63 - 1


@dataclass(frozen=True)
class DemoPrincipal:
    """Trusted in-process fixture, NOT a user-supplied header or credential."""
    account_id: str


@dataclass(frozen=True)
class Cursor:
    account_tag: str
    position: int


@dataclass(frozen=True)
class Record:
    record_id: str
    revision: int
    deleted: bool
    payload: dict[str, Any] | None


@dataclass(frozen=True)
class Page:
    records: tuple[Record, ...]
    cursor: Cursor
    has_more: bool


class RevisionConflict(ValueError):
    def __init__(self, current: Record | None):
        super().__init__("Record revision does not match")
        self.current = current


class IdempotencyConflict(ValueError):
    pass


def _key(value: str) -> str:
    if not isinstance(value, str) or not _KEY.fullmatch(value):
        raise ValueError("Invalid fixture identifier")
    return value


def _account(principal: DemoPrincipal) -> str:
    if not isinstance(principal, DemoPrincipal):
        raise TypeError("Supply a trusted in-process DemoPrincipal fixture")
    return _key(principal.account_id)


def _encode(payload: dict[str, Any]) -> str:
    if not isinstance(payload, dict):
        raise TypeError("Payload must be a JSON object")
    s = json.dumps(payload, allow_nan=False, sort_keys=True, separators=(",", ":"))
    if len(s.encode("utf-8")) > _MAX_DEMO_PAYLOAD:
        raise ValueError("Fixture payload too large")
    return s


def _record(row: sqlite3.Row | None) -> Record | None:
    if row is None:
        return None
    return Record(row["record_id"], row["revision"], bool(row["deleted"]),
                  json.loads(row["payload"]) if row["payload"] is not None else None)


class SyncStore:
    def __init__(self, db_path):
        if str(db_path) in ("", ":memory:"):
            raise ValueError("Provide a persistent local demo database path")
        self._path = db_path
        with closing(self._open()) as db:
            db.executescript("""
                PRAGMA journal_mode=WAL;
                CREATE TABLE IF NOT EXISTS records (
                    account TEXT NOT NULL, record_id TEXT NOT NULL,
                    revision INTEGER NOT NULL, deleted INTEGER NOT NULL, payload TEXT,
                    PRIMARY KEY(account, record_id)
                );
                CREATE TABLE IF NOT EXISTS feeds (
                    account TEXT PRIMARY KEY, position INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS changes (
                    account TEXT NOT NULL, position INTEGER NOT NULL,
                    record_id TEXT NOT NULL, revision INTEGER NOT NULL,
                    deleted INTEGER NOT NULL, payload TEXT,
                    PRIMARY KEY(account, position)
                );
                CREATE TABLE IF NOT EXISTS receipts (
                    account TEXT NOT NULL, request_id TEXT NOT NULL,
                    fingerprint TEXT NOT NULL, response TEXT NOT NULL,
                    PRIMARY KEY(account, request_id)
                );
            """)

    def _open(self):
        db = sqlite3.connect(self._path, timeout=10)
        db.row_factory = sqlite3.Row
        return db

    def get(self, principal: DemoPrincipal, record_id: str) -> Record | None:
        account, record_id = _account(principal), _key(record_id)
        with closing(self._open()) as db:
            return _record(db.execute(
                "SELECT * FROM records WHERE account=? AND record_id=?",
                (account, record_id)).fetchone())

    def write(self, principal: DemoPrincipal, request_id: str, record_id: str,
              expected_revision: int, *, payload: dict[str, Any] | None = None,
              delete: bool = False) -> Record:
        account, request_id, record_id = map(_key, (_account(principal), request_id, record_id))
        if type(expected_revision) is not int or not 0 <= expected_revision < _MAX_SQLITE_INT:
            raise ValueError("Invalid expected_revision")
        if type(delete) is not bool:
            raise TypeError("delete must be boolean")
        if delete and payload is not None:
            raise ValueError("Deletion cannot carry payload")
        encoded = None if delete else _encode(payload)
        fingerprint = hashlib.sha256(json.dumps(
            [record_id, expected_revision, delete, encoded], separators=(",", ":")
        ).encode()).hexdigest()

        with closing(self._open()) as db, db:
            db.execute("BEGIN IMMEDIATE")
            prior = db.execute(
                "SELECT fingerprint,response FROM receipts WHERE account=? AND request_id=?",
                (account, request_id)).fetchone()
            if prior:
                if prior["fingerprint"] != fingerprint:
                    raise IdempotencyConflict("Request ID already used with different content")
                return Record(**json.loads(prior["response"]))

            current = _record(db.execute(
                "SELECT * FROM records WHERE account=? AND record_id=?",
                (account, record_id)).fetchone())
            # Do not permit deletion of a never-created object or implicit resurrection.
            if expected_revision != (current.revision if current else 0) or (
                current and current.deleted
            ) or (delete and current is None):
                raise RevisionConflict(current)
            rev = expected_revision + 1
            db.execute("""
                INSERT INTO records VALUES(?,?,?,?,?)
                ON CONFLICT(account, record_id) DO UPDATE SET
                  revision=excluded.revision, deleted=excluded.deleted, payload=excluded.payload
            """, (account, record_id, rev, int(delete), encoded))
            db.execute("""
                INSERT INTO feeds VALUES(?,1) ON CONFLICT(account)
                DO UPDATE SET position=feeds.position+1
            """, (account,))
            position = db.execute(
                "SELECT position FROM feeds WHERE account=?", (account,)).fetchone()[0]
            db.execute("INSERT INTO changes VALUES(?,?,?,?,?,?)",
                       (account, position, record_id, rev, int(delete), encoded))
            result = Record(record_id, rev, delete, None if delete else json.loads(encoded))
            db.execute("INSERT INTO receipts VALUES(?,?,?,?)", (
                account, request_id, fingerprint, json.dumps(asdict(result))))
            return result

    def pull(self, principal: DemoPrincipal, cursor: Cursor | None = None, *, limit: int = 100) -> Page:
        account = _account(principal)
        if type(limit) is not int or not 1 <= limit <= 100:
            raise ValueError("Limit must be 1 through 100")
        # Tags catch accidental cross-account use; they are NOT cryptographic authority.
        tag = hashlib.sha256(account.encode()).hexdigest()
        if cursor is not None and (
            not isinstance(cursor, Cursor) or cursor.account_tag != tag
            or type(cursor.position) is not int or not 0 <= cursor.position <= _MAX_SQLITE_INT
        ):
            raise ValueError("Invalid or cross-account cursor")
        position = cursor.position if cursor else 0
        with closing(self._open()) as db, db:
            db.execute("BEGIN")
            high = db.execute("SELECT position FROM feeds WHERE account=?", (account,)).fetchone()
            if position > (high[0] if high else 0):
                raise ValueError("Cursor is beyond the committed stream")
            rows = db.execute(
                "SELECT * FROM changes WHERE account=? AND position>? ORDER BY position LIMIT ?",
                (account, position, limit + 1)).fetchall()
        batch = rows[:limit]
        tail = batch[-1]["position"] if batch else position
        return Page(tuple(_record(row) for row in batch), Cursor(tag, tail), len(rows) > limit)
