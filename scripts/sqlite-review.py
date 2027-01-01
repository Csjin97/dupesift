"""Inspect a stopped evaluation DB copy under test-results/sqlite-review."""
import argparse
import json
from pathlib import Path
import shutil
import sqlite3
import uuid
from contextlib import closing

root = Path(__file__).resolve().parents[1] / "test-results" / "sqlite-review"
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("name", help="snapshot filename without directory")
parser.add_argument("sql", nargs="?", default="SELECT name, sql FROM sqlite_schema WHERE type='table'")
args = parser.parse_args()
source = root / args.name
if (source.resolve().parent != root or Path(args.name).name != args.name
        or source.suffix.lower() not in {".db", ".sqlite", ".sqlite3"}):
    parser.error("expected a snapshot filename under test-results/sqlite-review")
allowed = {sqlite3.SQLITE_SELECT, sqlite3.SQLITE_READ, sqlite3.SQLITE_FUNCTION}
scratch = root / uuid.uuid4().hex
scratch.mkdir()
try:
    target = scratch / "snapshot.db"
    for suffix in ("", "-wal"):
        item = source.with_name(source.name + suffix)
        if suffix and not item.exists():
            continue
        if not item.is_file() or item.is_symlink() or item.stat().st_nlink != 1:
            parser.error("only regular snapshot copies accepted")
        shutil.copyfile(item, str(target) + suffix)
    with closing(sqlite3.connect(target.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA temp_store=MEMORY")
        db.set_authorizer(lambda op, *_: sqlite3.SQLITE_OK if op in allowed else sqlite3.SQLITE_DENY)
        try:
            cursor = db.execute(args.sql)
            print(json.dumps([c[0] for c in cursor.description]))
            for row in cursor.fetchmany(100):
                print(json.dumps(row, default=lambda value: f"<{len(value)} bytes>"))
        except sqlite3.Error as exc:
            parser.error(str(exc))
finally:
    shutil.rmtree(scratch)
