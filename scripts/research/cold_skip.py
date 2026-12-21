"""Replay deferred inference on completed, closed scoring-input snapshots."""

import argparse
import sqlite3
from pathlib import Path


def replay(db):
    # A final pHash group is a stronger signal than one available at file arrival.
    # Replay all persisted verification pairs, including negatives. This oracle
    # itself requires learned retrieval and cannot serve as a production gate.
    return db.execute("""
        WITH seeded AS (
            SELECT DISTINCT m.file_id FROM duplicate_group_members m
            JOIN duplicate_groups g ON g.id=m.group_id
            WHERE g.origin='phash' AND g.trust_level != 'EXACT'
        ), touched AS (
            SELECT file_a AS file_id FROM learned_relations
            UNION SELECT file_b FROM learned_relations
        ), files AS (
            SELECT sample_count-reused AS frames,
                   s.file_id IS NULL AS deferred, t.file_id IS NOT NULL AS needed,
                   CASE WHEN sample_count >= 8 THEN sample_count % 4 ELSE 0 END AS tail
            FROM learned_embeddings e
            LEFT JOIN seeded s USING(file_id)
            LEFT JOIN touched t USING(file_id)
            WHERE e.status='DONE'
        )
        SELECT count(*), total(frames), total(frames*deferred),
               total(deferred*needed), total(frames*deferred*needed),
               total(frames*(1-needed)), total(tail),
               (SELECT count(*) FROM learned_relations
                WHERE matched AND NOT veto_hit AND NOT phash_found
                  AND (file_a NOT IN seeded OR file_b NOT IN seeded))
        FROM files
    """).fetchone()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshots", type=Path, nargs="+")
    print("snapshot files frames deferred refill_files refill_frames untouched tail exposed_pairs")
    for path in parser.parse_args().snapshots:
        db = sqlite3.connect(path.resolve(strict=True).as_uri() + "?mode=ro&immutable=1", uri=True)
        try:
            print(path.parents[1].name, *map(int, replay(db)))
        finally:
            db.close()
