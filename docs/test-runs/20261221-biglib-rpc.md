# Large-Library UI Read Latency on a Scaled Synthetic DB (2026-12-21)

## Result

Every UI read stays fast at 30k files and 125k groups: the median is 0.7-10.6 ms
and the slowest first call is 72 ms (search). The one visible stall is lock
waiting. A read-pool hold of 0.65-0.93 s at 10k files and 2.3-2.7 s at 30k blocks
other reads queued behind it: `folder_stats` waited 428 ms at 10k and 775 ms at
30k. The hold grows roughly linearly with library size (estimate: about 9 s at
100k).

Follow-up logging confirmed the holder: the library view publisher's
`library_view::refresh` ran on a shared read-pool connection (`clusters_cached` is
test-only). The publisher now uses its own connection, which removes the queueing.
See [the snapshot1 record](20261221-snapshot1.md).

## Conditions

- DB: the hard eval DB (footage1 `3a44f106`, 321 files) cloned by
  `scaled_match_bench` 31 and 93 times. That gives 9,951 and 29,854 files with
  XOR-masked hashes and synthetic paths. The 30k DB has 125,507 clusters
  (`cluster_stats`) and 515,313 group-member rows.
- Server: release `dupesift-server` from local main `a31b3f5c`, `BelowNormal`,
  headless, no registered folders (nothing to scan). One run per size.
  The runner is `D:\dupesift-distill\tmp\run-biglib.ps1` (outside the repo).
- Each request ran 5 times back to back. `cold` means right after `/health/ready`
  while the startup match pass ran; `idle` means after `engine_status.matching`
  turned false. `list_clusters` and `cluster_tab_counts` used `review=unreviewed`
  (the server rejects a null review).

## Numbers

Median of calls 2-5 (first call in parentheses), ms:

| Request | 10k cold | 10k idle | 30k cold | 30k idle |
|---|---:|---:|---:|---:|
| engine_status | 2.3 (25.2) | 1.2 (2.2) | 0.8 (1.0) | 0.7 (0.8) |
| daemon_progress | 2.1 (12.1) | 1.4 (8.4) | 1.1 (27.0) | 1.2 (19.3) |
| folder_stats | 1.7 (3.2), max 432 | 1.2 (1.2) | 1.1 (1.0) | 1.2 (5.0), max 778 |
| cluster_stats | 1.4 (2.4) | 1.1 (1.0) | 0.8 (0.8) | 0.8 (0.9) |
| cluster_tab_counts | 1.5 (1.4) | 1.3 (1.2) | 0.7 (0.9) | 0.9 (1.2) |
| list_clusters, page 1 | 7.5 (10.7) | 10.6 (14.5) | 3.3 (10.8) | 3.3 (11.8) |
| list_clusters, offset 5000 | 6.5 (6.0) | 8.9 (11.8) | 3.4 (5.8) | 3.0 (2.9) |
| list_clusters, search | 1.5 (24.1) | 1.4 (22.1) | 3.9 (71.9) | 4.3 (65.4) |

Other observations from the same runs:

- Time to `/health/ready`: 1.6 s (10k) and 3.6 s (30k).
- Peak server private bytes: 181 MiB (10k) and 701 MiB (30k). An earlier 30k run
  without the idle phase peaked at 328 MiB, so the startup match pass and the
  snapshot together account for most of the peak (estimate).
- The startup match pass with `changed_files=0` still spent `partial_ms` 1,033 (10k)
  and 3,346 (30k). The no-change pass does work proportional to library size.
- Read-pool holds over the 500 ms threshold: 650, 776 and 934 ms (10k); 2,328,
  2,667 and 2,432 ms (30k).

## Limits

The paths are synthetic with no files on disk, so thumbnails fail and no scan
runs. This does not cover a browser, concurrent writers during a real scan, or HDD
or NAS I/O. Those parts of plan item 6 still need the real library or the NAS.
