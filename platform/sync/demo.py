from pathlib import Path
from tempfile import TemporaryDirectory

from sync_core import DemoPrincipal, RevisionConflict, SyncStore


def main():
    with TemporaryDirectory() as directory:
        store = SyncStore(Path(directory) / "fixture.sqlite")
        owner = DemoPrincipal("demo-account")
        other = DemoPrincipal("independent-demo-account")
        first = store.write(owner, "save-1", "note-1", 0, payload={"body": "First draft"})
        phone_cursor = store.pull(owner).cursor
        second = store.write(owner, "save-2", "note-1", 1, payload={"body": "Edited on desktop"})
        assert store.write(owner, "save-1", "note-1", 0, payload={"body": "First draft"}) == first
        try:
            store.write(owner, "phone-save", "note-1", 1, payload={"body": "Different edit"})
        except RevisionConflict as error:
            assert error.current == second
            print(f"Offline phone edit flagged against desktop revision {error.current.revision}.")
        else:
            raise AssertionError("Offline edit silently overwritten")
        deleted = store.write(owner, "delete-1", "note-1", 2, delete=True)
        page = store.pull(owner, phone_cursor)
        assert page.records == (second, deleted) and deleted.payload is None
        assert store.get(other, "note-1") is None and store.pull(other).records == ()
        print(f"Phone receives revision {second.revision} and deletion at revision {deleted.revision}.")
        print("Separate account received no records; original request replay was a no-op.")


if __name__ == "__main__":
    main()
