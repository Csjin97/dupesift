"""Unit tests for licensed noref video preparation."""

from __future__ import annotations

import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import numpy as np

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from prepare_data import assert_manifest_is_commercially_safe
from prepare_video_data import (
    candidate_plan,
    canonical_license_url,
    decode_noref,
    frame_phash,
    ia_query,
    license_name,
    near_eval_phash,
    phash_band_index,
    reject_reason,
    Candidate,
)


class PrepareVideoDataTests(unittest.TestCase):
    def test_decode_reaps_ffmpeg_on_frame_error(self):
        for raw, message in [(b"x", "partial gray frame"), (b"xy", "hash failed")]:
            child = Mock(stdout=io.BytesIO(raw), stderr=io.BytesIO())
            with (
                self.subTest(raw=raw),
                tempfile.TemporaryDirectory() as tmp,
                patch("prepare_video_data.probe_video", return_value=(2, 1, 1.0)),
                patch("prepare_video_data.subprocess.Popen", return_value=child),
                patch("prepare_video_data.frame_phash", side_effect=RuntimeError("hash failed")),
            ):
                root = Path(tmp)
                with self.assertRaisesRegex(RuntimeError, message):
                    decode_noref(root, root, root, root, root, np.empty(0))
                child.kill.assert_called_once()
                child.wait.assert_called_once()
                self.assertTrue(child.stdout.closed and child.stderr.closed)

    def test_only_cc0_pd_and_cc_by_names_are_accepted(self):
        self.assertEqual(
            license_name("https://creativecommons.org/publicdomain/zero/1.0/"),
            "CC0-1.0",
        )
        self.assertEqual(
            license_name("https://creativecommons.org/licenses/by/3.0/"), "CC-BY-3.0"
        )
        self.assertIsNone(
            license_name("https://creativecommons.org/licenses/by-sa/4.0/")
        )
        self.assertIsNone(
            license_name("https://creativecommons.org/licenses/by-nc/4.0/")
        )
        self.assertEqual(
            canonical_license_url("PDM-1.0"),
            "https://creativecommons.org/publicdomain/mark/1.0/",
        )

    def test_eval_and_blender_titles_are_rejected(self):
        for value in (
            "A VCSL re-encode.webm",
            "VCDB clip",
            "Big Buck Bunny scene",
            "Tears_of_Steel_720p",
            # Hard-negative eval talk channels are held out by channel, not by file.
            "File:Jane Doe, The Green Interview.webm",
            "Internet_Hall_of_Fame_2012-_Someone.webm",
            "ImaginingtheInternet",
        ):
            with self.subTest(value=value):
                self.assertIsNotNone(reject_reason(value))
        self.assertIsNone(reject_reason("Wikimedia city traffic"))
        self.assertIsNone(reject_reason("University lecture on soil science"))

    def test_talk_ia_query_adds_subject_filter_only_for_talk(self):
        url = "https://creativecommons.org/publicdomain/zero/1.0/"
        self.assertEqual(ia_query(url, "general"), f'mediatype:movies AND licenseurl:"{url}"')
        talk = ia_query(url, "talk")
        self.assertTrue(talk.startswith(f'mediatype:movies AND licenseurl:"{url}" AND ('))
        self.assertIn("subject:interview", talk)
        self.assertIn("subject:lecture", talk)

    def test_video_manifest_requires_attribution_and_commercial_flag(self):
        row = {
            "source": "wikimedia-commons",
            "source_id": "commons:1",
            "path": "video-frames/x/frame.png",
            "license_url": "https://creativecommons.org/licenses/by/4.0/",
            "commercial_use_allowed": True,
            "author": "Example Creator",
            "attribution_url": "https://commons.wikimedia.org/wiki/File:Example.webm",
        }
        assert_manifest_is_commercially_safe(row)
        with self.assertRaises(ValueError):
            assert_manifest_is_commercially_safe({**row, "author": ""})
        with self.assertRaises(ValueError):
            assert_manifest_is_commercially_safe(
                {**row, "commercial_use_allowed": False}
            )

    def test_plan_honors_byte_budget_and_duration_target(self):
        rows = [
            Candidate(
                source="wikimedia-commons",
                source_id=f"c:{index}",
                title=f"Video {index}",
                video_url="https://example.test/video",
                landing_url="https://example.test/page",
                author="Creator",
                license="CC0-1.0",
                license_url="https://creativecommons.org/publicdomain/zero/1.0/",
                bytes=bytes_,
                duration_sec=duration,
                checksum="",
                width=640,
                height=360,
                filename=f"{index}.mp4",
            )
            for index, (bytes_, duration) in enumerate(((10, 50), (20, 60), (5, 40)))
        ]
        selected = candidate_plan(rows, target_seconds=90, max_bytes=30, seed=2)
        self.assertLessEqual(sum(item.bytes for item in selected), 30)
        self.assertGreaterEqual(sum(item.duration_sec for item in selected), 90)

    def test_download_resumes_after_a_silently_closed_stream(self):
        import io
        from unittest import mock

        import prepare_video_data as pvd

        payload = b"x" * 10
        calls = []

        class Response(io.BytesIO):
            def __init__(self, body, status):
                super().__init__(body)
                self.status = status

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

        def fake_open(request, timeout):
            calls.append(request.get_header("Range"))
            # First response ends after 4 bytes with no error; the resume returns the rest.
            return Response(payload[:4], 200) if len(calls) == 1 else Response(payload[4:], 206)

        candidate = Candidate(
            "wikimedia-commons", "commons:1", "t", "https://example.test/v.webm", "l", "a",
            "CC0-1.0", "", len(payload), 10.0, "", 1, 1, "v.webm",
        )
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent) as root:
            destination = Path(root) / "v.webm"
            with mock.patch.object(pvd.HTTPS_OPENER, "open", side_effect=fake_open), \
                    mock.patch.object(pvd.time, "sleep"), \
                    mock.patch.object(pvd, "verify_remote_checksum", return_value=True):
                self.assertEqual(pvd.download_file(candidate, destination, 1000.0), len(payload))
            self.assertEqual(destination.read_bytes(), payload)
        self.assertEqual(calls, [None, "bytes=4-"])

    def test_plan_caps_videos_per_author(self):
        rows = [
            Candidate(
                "wikimedia-commons", f"commons:{index}", f"t{index}", "u", "l",
                "Series Channel" if index < 5 else f"Speaker {index}", "CC0-1.0", "",
                1, 10.0, "", 1, 1, f"f{index}.webm",
            )
            for index in range(8)
        ]
        selected = candidate_plan(rows, target_seconds=1_000, max_bytes=1_000, seed=1, max_per_author=2)
        authors = [item.author for item in selected]
        self.assertEqual(authors.count("Series Channel"), 2)
        self.assertEqual(len(selected), 5)

    def test_four_bit_phash_overlap_index_finds_near_hash(self):
        reference = 0x0123456789ABCDEF
        changed = reference ^ 0b10101
        index = phash_band_index({reference})
        self.assertEqual(near_eval_phash(changed, index), 3)
        self.assertIsNone(near_eval_phash(changed ^ (0xFFFF << 48), index))

    def test_flat_image_has_product_sentinel_phash(self):
        basis_path = Path(__file__).resolve().parents[3] / "crates/dupesift-fingerprint/src/dct_basis.rs"
        from prepare_video_data import dct_basis

        basis = dct_basis(basis_path.parents[3])
        self.assertEqual(
            frame_phash(np.full((24, 32), 127, dtype=np.uint8), basis),
            0,
        )
        gradient = np.arange(32, dtype=np.uint8)[None, :] + np.arange(
            24, dtype=np.uint8
        )[:, None]
        self.assertNotEqual(frame_phash(gradient, basis), 0)


if __name__ == "__main__":
    unittest.main()
