"""Compare completed product runs; raw output stays in ignored local storage."""
import argparse
import json
import os
import sqlite3
import subprocess
import sys
from pathlib import Path
from typing import Optional

try:
    from .common import ROOT, output_path, read_json, sha256, write_json
except ImportError:
    from common import ROOT, output_path, read_json, sha256, write_json


def run_eval_real(db_path: Path, gt_path: Path, dataset: str, rescue_path: Optional[Path] = None) -> dict:
    # DUPESIFT_EVAL_REAL names a verified binary (e.g. a frozen dev-env artifact's eval_real.exe) so
    # scoring never falls back to an implicit cargo build or a stale target/ file.
    explicit = os.environ.get("DUPESIFT_EVAL_REAL")
    if explicit and not Path(explicit).is_file():
        raise FileNotFoundError(f"DUPESIFT_EVAL_REAL does not exist: {explicit}")
    candidates = [Path(explicit)] if explicit else [
        ROOT / "target" / "release" / "eval_real.exe",
        ROOT / "target" / "release" / "eval_real",
        ROOT / "target" / "debug" / "eval_real.exe",
        ROOT / "target" / "debug" / "eval_real",
    ]
    binary = next((c for c in candidates if c.exists()), None)
    if not binary:
        cmd = ["cargo", "run", "--quiet", "-p", "dupesift-membench", "--bin", "eval_real", "--",
               str(db_path), str(gt_path), "--dataset", dataset, "--json"]
    else:
        cmd = [str(binary), str(db_path), str(gt_path), "--dataset", dataset, "--json"]
    if rescue_path:
        cmd += ["--rescue", str(rescue_path)]
    # stderr is kept on the error so callers (and tests) can tell the scorer's own refusal apart.
    proc = subprocess.run(cmd, text=True, capture_output=True)
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr)
        raise subprocess.CalledProcessError(proc.returncode, cmd, proc.stdout, proc.stderr)
    return json.loads(proc.stdout)


def load_run(run_dir, expected_videos):
    result = read_json(run_dir / 'result.json')
    metrics = read_json(run_dir / 'metrics.json')
    if result.get('status') != 'completed':
        raise ValueError('Product run is not completed')
    db = run_dir / 'dupesift.db'
    with sqlite3.connect(db.resolve().as_uri() + '?mode=ro', uri=True) as conn:
        active = {Path(p).stem for (p,) in conn.execute("SELECT path FROM files WHERE deleted_at IS NULL")}
        statuses = dict(conn.execute('SELECT state, COUNT(*) FROM task_queue GROUP BY state'))
    if active != set(expected_videos):
        raise ValueError('Product run file set differs from requested dataset')
    if any(count for status, count in statuses.items() if status not in ('DONE', 'COMPLETED')):
        raise ValueError(f'Product run has unfinished/failed tasks: {statuses}')
    # Runs since 2026-12-26 record the first idle poll (no confirmation tail); older runs only
    # have the observed-idle time, which includes a 10-15 s tail.
    wall = metrics.get('elapsed_to_idle_seconds') or metrics['elapsed_to_observed_idle_seconds']
    if wall <= 0:
        raise ValueError('Missing positive cold-scan wall time')
    wal = Path(str(db) + '-wal')
    provenance = dict(wall_sec=wall, worker_limit=metrics.get('worker_limit'),
                      throttle_mode=metrics.get('throttle_mode'), task_statuses=statuses,
                      result=result, db_sha256=sha256(db), metrics_sha256=sha256(run_dir / 'metrics.json'),
                      db_bytes=db.stat().st_size, wal_bytes=wal.stat().st_size if wal.exists() else 0,
                      job_peak_committed_bytes=metrics.get('job_peak_committed_bytes'),
                      completeness_limit='Legacy completed status + exact file set + task audit; no historical regroup-drain proof')
    return active, provenance


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--dataset-dir', type=Path, required=True)
    parser.add_argument('--dataset', choices=['vcsl', 'fivr'], required=True)
    parser.add_argument('--c1-run', type=Path, required=True)
    parser.add_argument('--c2-run', type=Path, required=True)
    parser.add_argument('--out-json', type=Path, required=True)
    args = parser.parse_args()
    output_path(args.out_json)
    videos = {p.stem for p in (args.dataset_dir / 'videos').glob('*.mp4')}
    gt_path = args.dataset_dir / 'ground_truth.json'
    output = {}
    for name, directory in [('c1', args.c1_run), ('c2', args.c2_run)]:
        active, provenance = load_run(directory, videos)
        output[name] = dict(evaluation=run_eval_real(directory / 'dupesift.db', gt_path, args.dataset),
                            provenance=provenance)
    write_json(args.out_json, output)
    print({name: row['provenance']['wall_sec'] for name, row in output.items()})


if __name__ == '__main__':
    main()
