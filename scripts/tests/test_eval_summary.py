"""Regression checks for evaluation reporting on synthetic inputs."""

import io
import sqlite3
import sys
import tempfile
import unittest
from contextlib import closing, redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import eval_summary


class SummaryTests(unittest.TestCase):
    def test_timings_ignore_inference_and_keep_colored_fields(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "server.out.log").write_bytes(
                b"infer_partial_ms=300.1\nwhole_ms=2 partial_ms=3 ranking_ms=7\n"
                b"\xff whole_ms\x1b[0m=9\n"
            )
            with redirect_stdout(io.StringIO()) as buf:
                eval_summary.timings(tmp)
            self.assertTrue(buf.getvalue().endswith("partial_ms=3, ranking_ms=7, whole_ms=11\n"))

    def test_copy_error_removes_working_directory_and_keeps_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "source.db"
            with closing(sqlite3.connect(db)) as conn:
                conn.execute("CREATE TABLE sample(id INTEGER)")
            before = db.read_bytes()
            with patch.object(eval_summary.shutil, "copy", side_effect=OSError("copy failed")):
                with self.assertRaisesRegex(OSError, "copy failed"):
                    eval_summary.table_sizes(db)
            self.assertEqual(db.read_bytes(), before)
            self.assertEqual(list(db.parent.iterdir()), [db])
