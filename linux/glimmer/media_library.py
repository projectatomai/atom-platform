"""Authorized, persistent media library for the local Glimmer prototype."""

from __future__ import annotations

from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path
import os
import sqlite3
import tempfile
from typing import BinaryIO, Literal

MediaKind = Literal["movie", "tv", "music"]


@dataclass(frozen=True)
class Edition:
    id: str
    kind: MediaKind
    title: str
    description: str
    label: str
    credit: str
    source_url: str
    license_url: str
    license_name: str
    source_file: str
    digest: str
    content_type: str
    poster: str | None = None


DEMO = Edition(
    id="peach.big-buck-bunny.trailer",
    kind="movie",
    title="Big Buck Bunny",
    description="A peaceful morning goes sideways when three woodland troublemakers cross paths with a gentle giant.",
    label="2008 · Trailer · 33 sec",
    credit="© 2008 Blender Foundation / www.bigbuckbunny.org",
    source_url="https://peach.blender.org/about/",
    license_url="https://creativecommons.org/licenses/by/3.0/",
    license_name="CC BY 3.0",
    source_file="big-buck-bunny-trailer.mp4",
    digest="fc0e3c725a10149e1a912bc6cbf85ccce5f5023ba5081ea5fc846443275867e0",
    content_type="video/mp4",
    poster="/assets/bunny.webp",
)


def copy_and_hash(source: BinaryIO, destination: BinaryIO) -> str:
    digest = sha256()
    while chunk := source.read(1024 * 1024):
        destination.write(chunk)
        digest.update(chunk)
    return digest.hexdigest()


class MediaLibrary:
    def __init__(self, directory: Path, sources: Path, editions: tuple[Edition, ...] = (DEMO,)) -> None:
        self.directory = directory
        self.sources = sources
        self.editions = {edition.id: edition for edition in editions}
        self.assets = directory / "assets"
        self.database = directory / "media.sqlite3"
        self.assets.mkdir(parents=True, exist_ok=True, mode=0o700)
        with self.connect() as db:
            db.execute("CREATE TABLE IF NOT EXISTS library (edition TEXT PRIMARY KEY, digest TEXT NOT NULL)")

    def connect(self) -> sqlite3.Connection:
        return sqlite3.connect(self.database, timeout=10, factory=ClosingConnection)

    def lookup(self, edition: Edition) -> Path | None:
        with self.connect() as db:
            row = db.execute("SELECT digest FROM library WHERE edition = ?", (edition.id,)).fetchone()
        asset = self.assets / edition.digest
        return asset if row == (edition.digest,) and asset.is_file() else None

    def catalog(self, query: str) -> list[dict[str, str | bool | None]]:
        terms = query.casefold().split()
        return [
            {
                "id": edition.id, "kind": edition.kind, "title": edition.title,
                "description": edition.description, "label": edition.label,
                "credit": edition.credit, "source": edition.source_url,
                "license": edition.license_url, "licenseName": edition.license_name, "poster": edition.poster,
                "available": self.lookup(edition) is not None,
            }
            for edition in self.editions.values()
            if all(term in f"{edition.title} {edition.label}".casefold() for term in terms)
        ]

    def request(self, edition: Edition) -> bool:
        """Return true when a request reuses a verified local asset."""
        with self.connect() as db:
            # Serializes requests across threads/processes. An interrupted copy leaves no library row.
            db.execute("BEGIN IMMEDIATE")
            existing = self.assets / edition.digest
            reused = existing.is_file()
            if not reused:
                with tempfile.NamedTemporaryFile(dir=self.assets, delete=False) as staged:
                    temporary = Path(staged.name)
                    try:
                        with (self.sources / edition.source_file).open("rb") as source:
                            if copy_and_hash(source, staged) != edition.digest:
                                raise ValueError("Authorized media checksum did not match.")
                        staged.flush()
                        os.fsync(staged.fileno())
                        os.replace(temporary, existing)
                    finally:
                        temporary.unlink(missing_ok=True)
            db.execute("INSERT OR REPLACE INTO library (edition, digest) VALUES (?, ?)", (edition.id, edition.digest))
            return reused


class ClosingConnection(sqlite3.Connection):
    """Close each independent browser request's database connection."""

    def __exit__(self, *args: object) -> bool:
        try:
            return super().__exit__(*args)
        finally:
            self.close()
