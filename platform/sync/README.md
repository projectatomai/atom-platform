# Glimmer account and sync: local prototype

This is a runnable SQLite reference for a shared account and incremental app-data sync. It does **not** start a server, authenticate a real person, use Apple or Google, connect to the internet, or accept real customer data. It needs Python 3.9+ and no packages.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v
PYTHONDONTWRITEBYTECODE=1 python3 demo.py
```

The fake account ID enters only via a trusted, in-process `DemoPrincipal`. Never deserialize one from a request. In production, authorization resolves the authenticated account **and the permitted app namespace**; one account is not permission for all apps to read all records. This demo deliberately represents only one type of dataset per account. The pagination cursor is an account-local committed position with a fixture-only account tag, not a signed/opaque token, network protocol, or authorization control.

- `get(principal, record_id)`: fetch scoped current state.
- `write(principal, request_id, record_id, expected_revision, payload=...)`: revision 0 creates; updates require exact prior revision. Return committed state or a `RevisionConflict` carrying current state. A client may ask the user to resolve overlapping edits; it should not silently apply “last writer wins” to private notes.
- `write(..., delete=True)`: tombstone records; ID reuse/resurrection is rejected. A client restore should use a new ID or a later reviewed explicit restore protocol.
- `pull(principal, cursor=None, limit=100)`: ordered committed updates and deletes after a resume cursor. Apply each page and persist its cursor in the same client transaction.
- An identical successful request ID returns the original result, even after a later edit or restart. Changed contents under the same ID are rejected. A stale write is not logged as a success; rebase after solving the conflict.

The reference appends historical payloads and retains receipts/tombstones indefinitely in the fixture database. It is **not** a production retention, privacy-deletion, credential, application permission, schema-evolution, or backup solution. See [Migration design](MIGRATION.md) for necessary production work.
