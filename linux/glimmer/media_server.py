"""Run the isolated Glimmer Media experience on a fresh loopback port."""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
from shutil import copyfileobj
from urllib.parse import parse_qs, urlsplit

from media_library import Edition, MediaLibrary

ASSETS = Path(__file__).with_name("media_assets")
STATIC = {
    "/": ("index.html", "text/html; charset=utf-8"),
    "/assets/media.css": ("media.css", "text/css; charset=utf-8"),
    "/assets/media.js": ("media.js", "text/javascript; charset=utf-8"),
    "/assets/bunny.webp": ("bunny.webp", "image/webp"),
}
RANGE = re.compile(r"bytes=(\d{0,18})-(\d{0,18})")


class MediaServer(ThreadingHTTPServer):
    def __init__(self, library: MediaLibrary) -> None:
        self.library = library
        super().__init__(("127.0.0.1", 0), MediaHandler)

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self.server_port}"


class MediaHandler(BaseHTTPRequestHandler):
    server: MediaServer

    def end_headers(self) -> None:
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Content-Security-Policy", "default-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'")
        super().end_headers()

    def trusted_host(self) -> bool:
        return self.headers.get("Host") == self.server.origin.removeprefix("http://")

    def respond(self, status: int, payload: bytes, content_type: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)

    def json_response(self, status: int, payload: object) -> None:
        self.respond(status, json.dumps(payload).encode(), "application/json")

    def do_GET(self) -> None:
        if not self.trusted_host():
            self.send_error(403)
            return
        url = urlsplit(self.path)
        if url.path in STATIC:
            file, content_type = STATIC[url.path]
            self.respond(200, (ASSETS / file).read_bytes(), content_type)
        elif url.path == "/api/catalog":
            query = parse_qs(url.query).get("q", [""])[0][:200]
            self.json_response(200, self.server.library.catalog(query))
        elif url.path.startswith("/play/"):
            edition = self.server.library.editions.get(url.path.removeprefix("/play/"))
            asset = self.server.library.lookup(edition) if edition else None
            if edition and asset:
                self.stream(edition, asset)
            else:
                self.send_error(404)
        else:
            self.send_error(404)

    do_HEAD = do_GET

    def do_POST(self) -> None:
        if not self.trusted_host() or self.headers.get("Origin") != self.server.origin:
            self.send_error(403)
            return
        if not self.path.startswith("/api/request/"):
            self.send_error(404)
            return
        edition = self.server.library.editions.get(self.path.removeprefix("/api/request/"))
        if edition is None:
            self.send_error(404)
            return
        try:
            reused = self.server.library.request(edition)
        except (OSError, ValueError):
            self.json_response(503, {"error": "This title is unavailable right now. Try again later."})
            return
        self.json_response(200 if reused else 201, {"available": True, "reused": reused})

    def stream(self, edition: Edition, asset: Path) -> None:
        with asset.open("rb") as media:
            size = os.fstat(media.fileno()).st_size
            requested = self.headers.get("Range")
            interval = byte_range(requested, size)
            if interval is None:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            start, stop = interval
            self.send_response(206 if requested else 200)
            self.send_header("Content-Type", edition.content_type)
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Length", str(stop - start + 1))
            if requested:
                self.send_header("Content-Range", f"bytes {start}-{stop}/{size}")
            self.end_headers()
            if self.command == "HEAD":
                return
            try:
                if not requested:
                    copyfileobj(media, self.wfile)
                else:
                    media.seek(start)
                    remaining = stop - start + 1
                    while remaining and (chunk := media.read(min(remaining, 64 * 1024))):
                        self.wfile.write(chunk)
                        remaining -= len(chunk)
            except (BrokenPipeError, ConnectionResetError):
                # A seek or closing the player can cancel an in-flight response.
                pass


def byte_range(header: str | None, size: int) -> tuple[int, int] | None:
    if header is None:
        return (0, size - 1)
    match = RANGE.fullmatch(header)
    if not match or not any(match.groups()):
        return None
    first, last = match.groups()
    if not first:
        return (max(0, size - int(last)), size - 1) if int(last) else None
    start = int(first)
    stop = min(int(last), size - 1) if last else size - 1
    return (start, stop) if start <= stop else None


def main(arguments: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sources", type=Path, default=Path(__file__).with_name("media_demo"),
                        help="directory with authorized source files (defaults to the bundled demo)")
    parser.add_argument("--library", type=Path, required=True, help="isolated local library directory")
    args = parser.parse_args(arguments)
    with MediaServer(MediaLibrary(args.library, args.sources)) as server:
        print(server.origin, flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
