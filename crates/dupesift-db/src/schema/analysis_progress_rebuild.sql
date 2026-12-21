-- 진행 집계(progress_paths·progress_totals)를 files·task_queue에서 다시 만든다. 식별자 규칙이 바뀔 때 쓴다.
DELETE FROM progress_paths;
INSERT INTO progress_paths(identity, indexed, size_bytes, null_payload, fg_pending, fg_running, part_pending, part_running, part_done, partial_available)
SELECT identity, MAX(indexed), MAX(size_bytes), MAX(null_payload), SUM(fg_pending), SUM(fg_running), SUM(part_pending), SUM(part_running), SUM(part_done), MAX(partial_available) FROM (
 SELECT 'p:' || f.path_key AS identity,
  c.indexed AS indexed,
  CASE WHEN c.indexed THEN f.size_bytes ELSE 0 END AS size_bytes,
  0 AS null_payload, 0 AS fg_pending, 0 AS fg_running, 0 AS part_pending, 0 AS part_running, 0 AS part_done,
  (r.partial_id IS NOT NULL) AS partial_available
 FROM files f JOIN file_analysis_completion c ON c.file_id=f.id LEFT JOIN fingerprint_refs r ON r.file_id = f.id
 UNION ALL
 SELECT CASE WHEN t.path IS NOT NULL THEN 'p:' || t.path WHEN t.payload IS NOT NULL THEN 'b:' || hex(t.payload) ELSE 't:' || t.id END,
  0, 0, t.payload IS NULL,
  (t.priority >= 0 AND t.state = 'PENDING'), (t.priority >= 0 AND t.state = 'RUNNING'),
  (t.priority = -200 AND t.state = 'PENDING'), (t.priority = -200 AND t.state = 'RUNNING'), (t.priority = -200 AND t.state = 'DONE'),
  0
 FROM task_queue t
) GROUP BY identity;
-- 위 삭제·삽입은 progress_paths 트리거로 합계를 갱신하지만, 이전 합계의 어긋남이 남지 않게 직접 다시 센다.
UPDATE progress_totals SET
 pending = (SELECT COUNT(*) FROM progress_paths WHERE fg_pending > 0),
 running = (SELECT COUNT(*) FROM progress_paths WHERE fg_running > 0),
 done = (SELECT COUNT(*) FROM progress_paths WHERE indexed = 1 AND fg_pending = 0 AND fg_running = 0),
 partial_pending = (SELECT COUNT(*) FROM progress_paths WHERE part_pending > 0 AND (indexed = 1 OR null_payload = 1)),
 partial_running = (SELECT COUNT(*) FROM progress_paths WHERE part_running > 0 AND (indexed = 1 OR null_payload = 1)),
 partial_done = (SELECT COUNT(*) FROM progress_paths WHERE (part_done > 0 OR partial_available = 1) AND (indexed = 1 OR null_payload = 1)),
 indexed_bytes = (SELECT COALESCE(SUM(size_bytes), 0) FROM progress_paths)
WHERE id = 1;

UPDATE progress_totals SET pending_bytes=(SELECT COALESCE(SUM(size_bytes),0) FROM task_queue WHERE state IN ('PENDING','RUNNING')) WHERE id=1;
