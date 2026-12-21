import sqlite3
import unittest

from scripts.research.cold_skip import replay


class ColdSkipTest(unittest.TestCase):
    def test_later_partner_and_negative_both_require_backfill(self):
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE learned_embeddings(file_id, sample_count, reused, status);
            INSERT INTO learned_embeddings VALUES
                (1,7,1,'DONE'), (2,8,0,'DONE'), (3,9,1,'DONE'),
                (4,10,0,'DONE'), (5,0,0,'FAILED');
            CREATE TABLE duplicate_groups(id, origin, trust_level);
            INSERT INTO duplicate_groups VALUES (1,'phash','NEAR'), (2,'learned','NEAR');
            CREATE TABLE duplicate_group_members(group_id, file_id);
            INSERT INTO duplicate_group_members VALUES (1,2),(1,2),(2,1),(2,2);
            CREATE TABLE learned_relations(file_a, file_b, matched, veto_hit, phash_found);
        """)
        self.assertEqual(replay(db), (4, 32, 24, 0, 0, 32, 3, 0))
        db.executescript("""
            INSERT INTO learned_relations VALUES (1,2,1,0,0),(1,3,0,0,0),(2,3,1,1,0);
        """)
        self.assertEqual(replay(db), (4, 32, 24, 2, 14, 10, 3, 1))
