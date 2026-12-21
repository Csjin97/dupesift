"""License, holdout exclusion, and release-flag tests for prepared manifests."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from prepare_data import (
    assert_manifest_is_commercially_safe,
    assert_not_eval_source,
    normalize_license,
    openimages_license,
)


class PrepareDataTests(unittest.TestCase):
    def openimages_row(self, **overrides):
        row = {
            "source": "openimages-v7",
            "source_id": "0123456789abcdef",
            "path": "openimages-v7/0123456789abcdef.jpg",
            "commercial_use_allowed": True,
            "license_url": "https://creativecommons.org/licenses/by/2.0/",
            "original_url": "https://example.test/image.jpg",
            "attribution_url": "https://example.test/photo/123",
        }
        row.update(overrides)
        return row

    def test_only_commercial_redistributable_openimages_licenses_are_allowed(self):
        allowed = {
            "https://creativecommons.org/licenses/by/2.0/",
            "http://creativecommons.org/licenses/by/3.0",
            "https://creativecommons.org/licenses/by/4.0/",
            "https://creativecommons.org/publicdomain/zero/1.0/",
            "https://creativecommons.org/publicdomain/mark/1.0/",
        }
        for value in allowed:
            self.assertIsNotNone(openimages_license(value), value)
        for value in (
            "https://creativecommons.org/licenses/by-nc/2.0/",
            "https://creativecommons.org/licenses/by-nc/4.0/",
            "https://creativecommons.org/licenses/by-sa/4.0/",
            "https://creativecommons.org/licenses/by-nd/4.0/",
        ):
            self.assertIsNone(openimages_license(value), value)
        self.assertEqual(
            normalize_license("http://creativecommons.org/licenses/by/2.0"),
            "https://creativecommons.org/licenses/by/2.0/",
        )

    def test_eval_source_tokens_are_rejected_everywhere(self):
        for token in ("vcsl", "FIVR", "vcdb", "synthetic_v2", "synthetic-v2"):
            with self.subTest(token=token):
                with self.assertRaises(ValueError):
                    assert_not_eval_source(f"https://example.test/{token}/image.jpg")
        assert_not_eval_source("FIVrhx5gJk+w+h6ZZzlbdQ==")

    def test_openimages_row_requires_commercial_and_allowed_license(self):
        assert_manifest_is_commercially_safe(self.openimages_row())
        with self.assertRaises(ValueError):
            assert_manifest_is_commercially_safe(
                self.openimages_row(commercial_use_allowed=False)
            )
        with self.assertRaises(ValueError):
            assert_manifest_is_commercially_safe(
                self.openimages_row(
                    license_url="https://creativecommons.org/licenses/by-nc/4.0/"
                )
            )


if __name__ == "__main__":
    unittest.main()
