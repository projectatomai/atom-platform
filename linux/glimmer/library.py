"""Read the first-party public Glimmer library and save an offline snapshot."""
from dataclasses import dataclass
import json
import os
from pathlib import Path
import tempfile
from urllib.request import HTTPRedirectHandler, Request, build_opener

LIBRARY_URL = "https://projectatom.ai/api/glimmer/library?limit=30"
MAX_BYTES = 1_500_000
CACHE_VERSION = 1

@dataclass(frozen=True)
class Article:
    title: str
    category: str
    body: str

class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None

def parse(raw: bytes) -> list[Article]:
    if len(raw) > MAX_BYTES:
        raise ValueError("Library snapshot is too large.")
    payload = json.loads(raw)
    if not isinstance(payload, dict) or not isinstance(payload.get("items"), list):
        raise ValueError("Invalid Glimmer library response.")
    out = []
    for row in payload["items"][:30]:
        if not isinstance(row, dict):
            continue
        title, category, body = (row.get(k) for k in ("title", "category", "body"))
        if not all(isinstance(v, str) for v in (title, category, body)):
            continue
        if title.strip() and body.strip():
            out.append(Article(title.strip()[:300], category.strip()[:120], body.strip()[:24000]))
    if not out:
        raise ValueError("The server returned no readable guides.")
    return out

def read_remote() -> list[Article]:
    request = Request(LIBRARY_URL, headers={"Accept": "application/json", "User-Agent": "GlimmerDesktop/0.1"})
    with build_opener(NoRedirect).open(request, timeout=12) as response:
        if response.headers.get_content_type() != "application/json":
            raise ValueError("The library did not return JSON.")
        return parse(response.read(MAX_BYTES + 1))

def cache_path() -> Path:
    default = Path.home() / ".cache"
    return Path(os.environ.get("XDG_CACHE_HOME") or default) / "glimmer-desktop" / "public-library.json"

def save_public(articles: list[Article], path: Path) -> None:
    items = [{"title": a.title, "category": a.category, "body": a.body} for a in articles]
    raw = json.dumps({"version": CACHE_VERSION, "items": items}, ensure_ascii=False).encode()
    if len(raw) > MAX_BYTES:
        raise ValueError("Library snapshot is too large to cache.")
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".glimmer-", delete=False) as file:
        name = file.name
        try:
            file.write(raw)
            file.flush()
            os.fsync(file.fileno())
            os.replace(name, path)
        finally:
            Path(name).unlink(missing_ok=True)

def read_cached(path: Path) -> list[Article]:
    with path.open("rb") as f:
        raw = f.read(MAX_BYTES + 1)
    doc = json.loads(raw) if len(raw) <= MAX_BYTES else None
    if not isinstance(doc, dict) or doc.get("version") != CACHE_VERSION:
        raise ValueError("Unsupported offline snapshot.")
    return parse(raw)

def matching(articles: list[Article], query: str) -> list[Article]:
    terms = query.casefold().split()
    return [a for a in articles if all(term in f"{a.title} {a.category} {a.body}".casefold() for term in terms)]
