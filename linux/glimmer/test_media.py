from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import tempfile
import threading
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from media_library import DEMO, MediaLibrary
from media_server import MediaServer


class MediaTests(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.source = root / "sources"
        self.source.mkdir()
        self.directory = root / "library"
        self.data = b"synthetic byte-range fixture"
        item = replace(DEMO, digest=sha256(self.data).hexdigest())
        self.edition = item
        self.local_source = self.source / item.source_file
        self.local_source.write_bytes(self.data)
        self.library = MediaLibrary(self.directory, self.source, (item,))

    def test_bundled_authorized_demo_is_importable(self) -> None:
        bundled = Path(__file__).with_name("media_demo")
        library = MediaLibrary(self.directory, bundled)
        self.assertFalse(library.request(DEMO))
        self.assertTrue(library.request(DEMO))
        self.assertEqual(sha256(library.lookup(DEMO).read_bytes()).hexdigest(), DEMO.digest)

    def test_request_reuse_and_reopen(self) -> None:
        self.assertEqual(self.library.catalog("big BUNNY")[0]["available"], False)
        self.assertEqual(self.library.catalog("different"), [])
        with ThreadPoolExecutor(2) as workers:
            outcomes = list(workers.map(self.library.request, (self.edition, self.edition)))
        self.assertCountEqual(outcomes, [False, True])
        self.local_source.unlink()
        reopened = MediaLibrary(self.directory, self.source, (self.edition,))
        self.assertTrue(reopened.request(self.edition))
        self.assertEqual(reopened.lookup(self.edition).read_bytes(), self.data)
        self.assertEqual(len(list(reopened.assets.iterdir())), 1)

    def test_wrong_source_hash_does_not_publish_bytes(self) -> None:
        self.local_source.write_bytes(b"unexpected bytes")
        with self.assertRaises(ValueError):
            self.library.request(self.edition)
        self.assertIsNone(self.library.lookup(self.edition))
        self.assertEqual(list(self.library.assets.iterdir()), [])
        self.local_source.write_bytes(self.data)
        self.assertFalse(self.library.request(self.edition))

    def test_catalog_supports_three_kinds_and_dedupes_editions_by_bytes(self) -> None:
        tv = replace(self.edition, id="tv.fixture", kind="tv", title="Fixture episode")
        music = replace(self.edition, id="music.fixture", kind="music", title="Fixture album")
        library = MediaLibrary(self.directory, self.source, (self.edition, tv, music))
        self.assertEqual({row["kind"] for row in library.catalog("")}, {"movie", "tv", "music"})
        self.assertFalse(library.request(tv))
        self.assertTrue(library.request(music))
        self.assertIsNone(library.lookup(self.edition))
        self.assertEqual(library.lookup(tv), library.lookup(music))

    def test_http_requires_same_origin_and_serves_only_approved_ranges(self) -> None:
        with MediaServer(self.library) as server:
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            origin = server.origin
            play = origin + "/play/" + self.edition.id
            request = origin + "/api/request/" + self.edition.id
            try:
                for url, method, headers, status in (
                    (play, "GET", {}, 404),
                    (request, "POST", {"Origin": "https://unrelated.example"}, 403),
                    (request + ".unknown", "POST", {"Origin": origin}, 404),
                    (origin + "/api/catalog", "GET", {"Host": "unrelated.example"}, 403),
                    (origin + "/admin", "GET", {}, 404),
                ):
                    with self.assertRaises(HTTPError) as caught:
                        urlopen(Request(url, method=method, headers=headers))
                    self.assertEqual(caught.exception.code, status)
                    caught.exception.close()
                for expected, reused in [(201, False), (200, True)]:
                    with urlopen(Request(request, method="POST", headers={"Origin": origin})) as response:
                        self.assertEqual(response.status, expected)
                        self.assertEqual(json.load(response), {"available": True, "reused": reused})
                with urlopen(Request(play, headers={"Range": "bytes=4-8"})) as response:
                    self.assertEqual(response.status, 206)
                    self.assertEqual(response.read(), self.data[4:9])
                with urlopen(Request(play, headers={"Range": "bytes=-3"})) as response:
                    self.assertEqual(response.read(), self.data[-3:])
                with self.assertRaises(HTTPError) as caught:
                    urlopen(Request(play, headers={"Range": "bytes=200-"}))
                self.assertEqual(caught.exception.code, 416)
                caught.exception.close()
            finally:
                server.shutdown()
                worker.join()
