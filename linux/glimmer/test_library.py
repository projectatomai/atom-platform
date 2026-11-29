import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from library import Article, NoRedirect, matching, parse, read_cached, save_public

class LibraryTests(unittest.TestCase):
    def test_public_content_only(self):
        raw = json.dumps({"items":[{"title":"Cats","body":"Part 1","category":"Pets","author":"Excluded"},{"title":"Incomplete"}]}).encode()
        self.assertEqual(parse(raw), [Article("Cats", "Pets", "Part 1")])

    def test_malformed_size_and_empty_rejected(self):
        for candidate in (b'abc', b'[]', b'{"items":[7]}', b'x'*1_500_001):
            with self.subTest(candidate=candidate[:15]), self.assertRaises(ValueError):
                parse(candidate)

    def test_filter_matches_category_and_body(self):
        self.assertEqual(matching([Article("Cats", "Pets", "Companion animal")], "PETS animal"), [Article("Cats", "Pets", "Companion animal")])
        self.assertEqual(matching([Article("Cats", "Pets", "Companion animal")], "Dogs"), [])

    def test_cache_restarts_and_failed_replace_preserves_previous_copy(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)/"snapshot.json"
            first = [Article("Guide", "Public", "Read offline")]
            save_public(first, path)
            with patch("library.os.replace", side_effect=OSError("simulated save error")):
                with self.assertRaises(OSError):
                    save_public([Article("New", "Public", "New copy")], path)
            self.assertEqual(read_cached(path), first)
            self.assertEqual(list(path.parent.iterdir()), [path])

    def test_disallow_redirects_at_network_boundary(self):
        self.assertIsNone(NoRedirect().redirect_request(None, None, 302, "", None, "https://example.net"))

if __name__ == "__main__":
    unittest.main()
