#!/usr/bin/env python3
"""
Threshold recalibration sweep for dupesift precise-scan learned verification.

Delegates all pair grading to the exact Rust product decision engine
(`crates/dupesift-membench/src/bin/precise_regrade.rs` ->
`dupesift_matcher::learned_verify::decide_pair_with_thresholds`) so threshold sweeps have
exact parity with production (offset voting, monotone alignment, hollow/intro-outro/10 s
guards, informative-gap rules, audio boost, temporal-difference veto, and pHash-found
veto exemption). Python handles only safe DB copying, ground-truth loading, sweeping,
and reporting.
"""

import argparse
import csv
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import tempfile
from collections import defaultdict

PRODUCT_SAMPLE_THRESHOLD = 0.70
PRODUCT_AUDIO_BOOST_THRESHOLD = 0.63
PRODUCT_DIFF_THRESHOLD = 0.40


def copy_db_readonly(src_db: pathlib.Path, tmp_dir: pathlib.Path, tag: str) -> pathlib.Path:
    """Copy SQLite DB (+ WAL/SHM if present) so the original eval DB is never touched."""
    dst = tmp_dir / f"{tag}.db"
    shutil.copy2(src_db, dst)
    for suffix in ("-wal", "-shm"):
        side = pathlib.Path(str(src_db) + suffix)
        if side.is_file():
            shutil.copy2(side, pathlib.Path(str(dst) + suffix))
    return dst


def load_files(db_path: pathlib.Path) -> dict[int, str]:
    con = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    try:
        return {
            int(fid): path
            for fid, path in con.execute("SELECT id, path FROM files WHERE deleted_at IS NULL")
        }
    finally:
        con.close()


def _parse_spans(span_spec: str):
    out = []
    for part in span_spec.split("+"):
        part = part.strip()
        if ":" not in part:
            continue
        src, rng = part.rsplit(":", 1)
        if "-" not in rng:
            continue
        s, e = rng.split("-", 1)
        try:
            out.append((src, int(s), int(e)))
        except ValueError:
            continue
    return out


def _overlap_ms(spans_a, spans_b) -> int:
    total = 0
    for sa, a0, a1 in spans_a:
        for sb, b0, b1 in spans_b:
            if sa == sb:
                ov = min(a1, b1) - max(a0, b0)
                if ov > 0:
                    total += ov
    return total


def load_synthetic_gt(manifest_tsv: pathlib.Path, files: dict[int, str]):
    by_name = {pathlib.Path(p).name: fid for fid, p in files.items()}
    items = []
    with open(manifest_tsv, "r", encoding="utf-8") as f:
        for row in csv.reader(f, delimiter="\t"):
            # Two manifest layouts exist: name, category, spans (corpus/normal) and
            # name, category, source, group, spans (hard, hard-negative corpora).
            if len(row) >= 5:
                name, cat, src, _grp, span_spec = row[:5]
            elif len(row) == 3:
                name, cat, span_spec = row
                src = span_spec.split(":", 1)[0]
            else:
                continue
            fid = by_name.get(name)
            if fid is None:
                continue
            items.append({
                "fid": fid,
                "name": name,
                "category": cat,
                "source": src,
                "spans": _parse_spans(span_spec),
            })

    positives, negatives = [], []
    for i in range(len(items)):
        for j in range(i + 1, len(items)):
            a, b = items[i], items[j]
            pair = (min(a["fid"], b["fid"]), max(a["fid"], b["fid"]))
            ov = _overlap_ms(a["spans"], b["spans"])
            is_neg_cat = a["category"].endswith("_neg") or b["category"].endswith("_neg")
            if ov >= 10_000 and not is_neg_cat:
                len_a = sum(e - s for _, s, e in a["spans"]) or 1
                len_b = sum(e - s for _, s, e in b["spans"]) or 1
                kind = "dup" if (ov / max(len_a, len_b)) >= 0.80 else "clip"
                positives.append((pair, kind))
            elif ov == 0:
                neg_cat = a["category"] if a["category"].endswith("_neg") else (
                    b["category"] if b["category"].endswith("_neg") else "cross_source"
                )
                negatives.append((pair, neg_cat))
    return positives, negatives


def load_vcsl_gt(gt_json: pathlib.Path, files: dict[int, str]):
    by_stem = {pathlib.Path(p).stem: fid for fid, p in files.items()}
    for fid, p in files.items():
        first_part = pathlib.Path(p).name.split(".")[0]
        by_stem.setdefault(first_part, fid)
    data = json.loads(gt_json.read_text(encoding="utf-8"))
    positives, negatives = [], []
    seen_pos, seen_neg = set(), set()
    for entry in data.get("positive_pairs", []):
        fa = by_stem.get(entry["query_id"])
        fb = by_stem.get(entry["reference_id"])
        if fa is None or fb is None or fa == fb:
            continue
        pair = (min(fa, fb), max(fa, fb))
        if pair not in seen_pos:
            seen_pos.add(pair)
            positives.append((pair, "vcsl_pos"))
    for entry in data.get("negative_pairs", []):
        fa = by_stem.get(entry["query_id"])
        fb = by_stem.get(entry["reference_id"])
        if fa is None or fb is None or fa == fb:
            continue
        pair = (min(fa, fb), max(fa, fb))
        if pair not in seen_neg and pair not in seen_pos:
            seen_neg.add(pair)
            negatives.append((pair, "vcsl_neg"))
    return positives, negatives


def load_fivr_gt(gt_json: pathlib.Path, files: dict[int, str]):
    """Load FIVR ground_truth.json: ND + DS positives vs CS/IS true hard negatives."""
    by_stem = {pathlib.Path(p).stem: fid for fid, p in files.items()}
    data = json.loads(gt_json.read_text(encoding="utf-8"))
    positives, negatives = [], []
    seen_pos, seen_neg = set(), set()
    for entry in data.get("positive_pairs", []):
        fa = by_stem.get(entry["query_id"])
        fb = by_stem.get(entry["target_id"])
        if fa is None or fb is None or fa == fb:
            continue
        pair = (min(fa, fb), max(fa, fb))
        if pair not in seen_pos:
            seen_pos.add(pair)
            positives.append((pair, entry.get("label", "ND")))
    for entry in data.get("hard_negative_pairs", []):
        fa = by_stem.get(entry["query_id"])
        fb = by_stem.get(entry["target_id"])
        if fa is None or fb is None or fa == fb:
            continue
        pair = (min(fa, fb), max(fa, fb))
        label = entry.get("label", "hard_neg")
        if label == "DS":
            if pair not in seen_pos:
                seen_pos.add(pair)
                positives.append((pair, "DS"))
        elif pair not in seen_neg and pair not in seen_pos:
            seen_neg.add(pair)
            negatives.append((pair, label))
    return positives, negatives


def resolve_regrade_bin(explicit: pathlib.Path | None) -> pathlib.Path:
    if explicit is not None:
        if not explicit.is_file():
            raise FileNotFoundError(f"precise_regrade binary not found: {explicit}")
        return explicit
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    exe = "precise_regrade.exe" if os.name == "nt" else "precise_regrade"
    for profile in ("release", "debug"):
        cand = repo_root / "target" / profile / exe
        if cand.is_file():
            return cand
    raise FileNotFoundError(
        "precise_regrade binary not found under target/{release,debug}/; "
        "build with: cargo build --release -p dupesift-membench --bin precise_regrade"
    )


def sweep_dataset(
    name: str,
    db_path: pathlib.Path,
    gt_path: pathlib.Path,
    kind: str,
    thetas: list[float],
    diff_theta: float,
    model_id: str | None,
    validate_db: bool,
    regrade_bin: pathlib.Path,
    tmp_dir: pathlib.Path,
):
    copied = copy_db_readonly(db_path, tmp_dir, name)
    files = load_files(copied)
    if kind == "synthetic":
        positives, negatives = load_synthetic_gt(gt_path, files)
    elif kind == "vcsl":
        positives, negatives = load_vcsl_gt(gt_path, files)
    elif kind == "fivr":
        positives, negatives = load_fivr_gt(gt_path, files)
    else:
        raise ValueError(f"Unknown dataset kind: {kind}")

    all_pairs = sorted({p for p, _ in positives} | {p for p, _ in negatives})
    pairs_file = tmp_dir / f"{name}-pairs.json"
    pairs_file.write_text(json.dumps([[a, b] for a, b in all_pairs]), encoding="utf-8")

    cmd = [
        str(regrade_bin),
        "--db", str(copied),
        "--pairs-json", str(pairs_file),
        "--thetas", ",".join(f"{t:.4f}" for t in thetas),
        "--diff-theta", f"{diff_theta:.4f}",
    ]
    if model_id:
        cmd.extend(["--model-id", model_id])
    if validate_db:
        cmd.append("--check-parity")

    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"precise_regrade failed ({proc.returncode}): {proc.stderr}")
    data = json.loads(proc.stdout)

    print(f"\n==================== {name} ({kind}) ====================")
    print(
        f"DB copy: {copied.name} | model_id={data['model_id']} | "
        f"seqs={data['sequences_loaded']} | phash_pairs={data['phash_pair_count']} | "
        f"pos={len(positives)} | neg={len(negatives)}"
    )

    parity = data.get("parity_at_065")
    if parity is not None:
        c = max(parity["compared"], 1)
        print(
            f"Parity vs DB stored learned_relations ({PRODUCT_SAMPLE_THRESHOLD:.2f}/{PRODUCT_AUDIO_BOOST_THRESHOLD:.2f}/{PRODUCT_DIFF_THRESHOLD:.2f}): "
            f"matched={parity['matched_equal']}/{parity['compared']} ({100*parity['matched_equal']/c:.2f}%), "
            f"veto_hit={parity['veto_equal']}/{parity['compared']} ({100*parity['veto_equal']/c:.2f}%), "
            f"both={parity['exact_both_equal']}/{parity['compared']} ({100*parity['exact_both_equal']/c:.2f}%), "
            f"score={parity['score_equal']}/{parity['compared']}, "
            f"explained={parity['explained_equal']}/{parity['compared']}"
        )

    header = (
        f"{'theta':>6s} | {'TP/Pos':>10s} | {'Recall':>7s} | {'FP/Neg':>10s} | "
        f"{'FPR':>6s} | {'Vetoed':>6s} | {'Note'}"
    )
    print(header)
    print("-" * len(header))

    results = []
    baseline_row = None
    for sw in data["sweeps"]:
        theta = float(sw["theta"])
        by_pair = {(d["file_a"], d["file_b"]): d for d in sw["decisions"]}
        tp = 0
        fp = 0
        vetoed = 0
        for p, _cat in positives:
            d = by_pair.get(p)
            if d is None:
                continue
            if d["accepted"]:
                tp += 1
            if d["veto_hit"] and not d["phash_found"]:
                vetoed += 1
        for p, _cat in negatives:
            d = by_pair.get(p)
            if d is None:
                continue
            if d["accepted"]:
                fp += 1
            if d["veto_hit"] and not d["phash_found"]:
                vetoed += 1
        rec = tp / max(len(positives), 1)
        fpr = fp / max(len(negatives), 1)
        is_base = abs(theta - PRODUCT_SAMPLE_THRESHOLD) < 1e-4
        note = f"<-- product default ({PRODUCT_SAMPLE_THRESHOLD:.2f})" if is_base else ""
        row = {
            "theta": round(theta, 4),
            "tp": tp,
            "pos": len(positives),
            "recall": round(rec, 4),
            "fp": fp,
            "neg": len(negatives),
            "fpr": round(fpr, 4),
            "vetoed": vetoed,
        }
        results.append(row)
        if is_base:
            baseline_row = row
        print(
            f"{theta:6.3f} | {tp:4d}/{len(positives):<5d} | {100*rec:6.2f}% | "
            f"{fp:4d}/{len(negatives):<5d} | {100*fpr:5.2f}% | {vetoed:6d} | {note}"
        )

    fp_cap = baseline_row["fp"] if baseline_row is not None else min(r["fp"] for r in results)
    eligible = [r for r in results if r["fp"] <= fp_cap] or results
    best = min(
        eligible,
        key=lambda r: (-r["recall"], r["fp"], abs(r["theta"] - PRODUCT_SAMPLE_THRESHOLD), -r["theta"]),
    )
    print(
        f"Recommended theta (FP<={fp_cap}, max recall): {best['theta']:.3f} "
        f"(TP={best['tp']}/{best['pos']} [{100*best['recall']:.2f}%], FP={best['fp']}/{best['neg']})"
    )
    if baseline_row:
        print(
            f"Delta vs product {PRODUCT_SAMPLE_THRESHOLD:.2f}: dFP={best['fp']-baseline_row['fp']:+d}, "
            f"dTP={best['tp']-baseline_row['tp']:+d}"
        )
    return {
        "dataset": name,
        "kind": kind,
        "model_id": data["model_id"],
        "diff_theta": diff_theta,
        "parity_at_065": parity,
        "recommended": best,
        "baseline_065": baseline_row,
        "sweep": results,
    }


def main():
    ap = argparse.ArgumentParser(
        description="Sweep precise-scan similarity thresholds via Rust precise_regrade on copied DBs."
    )
    ap.add_argument("--synthetic-db", type=pathlib.Path)
    ap.add_argument("--synthetic-gt", type=pathlib.Path)
    ap.add_argument("--vcsl-db", type=pathlib.Path)
    ap.add_argument("--vcsl-gt", type=pathlib.Path)
    ap.add_argument("--fivr-db", type=pathlib.Path)
    ap.add_argument("--fivr-gt", type=pathlib.Path)
    ap.add_argument("--regrade-bin", type=pathlib.Path, default=None)
    ap.add_argument("--model-id", default=None)
    ap.add_argument("--theta-min", type=float, default=0.50)
    ap.add_argument("--theta-max", type=float, default=0.80)
    ap.add_argument("--theta-step", type=float, default=0.025)
    ap.add_argument("--diff-theta", type=float, default=PRODUCT_DIFF_THRESHOLD)
    ap.add_argument("--validate-db-relations", action="store_true")
    ap.add_argument("--temp-root", type=pathlib.Path, default=None)
    ap.add_argument("--out-json", type=pathlib.Path, default=None)
    args = ap.parse_args()

    regrade_bin = resolve_regrade_bin(args.regrade_bin)

    thetas = []
    t = args.theta_min
    while t <= args.theta_max + 1e-9:
        thetas.append(round(t, 4))
        t += args.theta_step
    if all(abs(x - PRODUCT_SAMPLE_THRESHOLD) > 1e-6 for x in thetas):
        thetas.append(PRODUCT_SAMPLE_THRESHOLD)
        thetas.sort()

    jobs = []
    if args.synthetic_db and args.synthetic_gt:
        jobs.append(("synthetic_v2", args.synthetic_db, args.synthetic_gt, "synthetic"))
    if args.vcsl_db and args.vcsl_gt:
        jobs.append(("vcsl", args.vcsl_db, args.vcsl_gt, "vcsl"))
    if args.fivr_db and args.fivr_gt:
        jobs.append(("fivr", args.fivr_db, args.fivr_gt, "fivr"))
    if not jobs:
        ap.error("Provide at least one (--<dataset>-db and --<dataset>-gt) pair.")

    temp_root = args.temp_root or (pathlib.Path(__file__).resolve().parent.parent / "test-results")
    temp_root.mkdir(parents=True, exist_ok=True)
    tmp_dir = pathlib.Path(tempfile.mkdtemp(prefix="recal-db-", dir=temp_root))
    all_reports = []
    try:
        for name, db_p, gt_p, kind in jobs:
            rep = sweep_dataset(
                name, db_p, gt_p, kind, thetas, args.diff_theta, args.model_id,
                args.validate_db_relations, regrade_bin, tmp_dir,
            )
            all_reports.append(rep)
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)

    if len(all_reports) > 1:
        print("\n==================== JOINT SUMMARY ====================")
        by_theta = defaultdict(lambda: {"fp": 0, "rec_sum": 0.0, "n": 0, "all_ok": True})
        for rep in all_reports:
            cap = rep["baseline_065"]["fp"] if rep["baseline_065"] else min(r["fp"] for r in rep["sweep"])
            for row in rep["sweep"]:
                agg = by_theta[row["theta"]]
                agg["fp"] += row["fp"]
                agg["rec_sum"] += row["recall"]
                agg["n"] += 1
                if row["fp"] > cap:
                    agg["all_ok"] = False
        ok_thetas = [th for th, agg in by_theta.items() if agg["all_ok"]]
        pool = ok_thetas if ok_thetas else list(by_theta.keys())
        best_t = min(
            pool,
            key=lambda th: (-by_theta[th]["rec_sum"], by_theta[th]["fp"], abs(th - PRODUCT_SAMPLE_THRESHOLD), -th),
        )
        print(
            f"Joint recommended theta: {best_t:.3f} "
            f"(total FP={by_theta[best_t]['fp']}, mean recall={100*by_theta[best_t]['rec_sum']/by_theta[best_t]['n']:.2f}%, "
            f"all_datasets_fp_le_baseline={by_theta[best_t]['all_ok']})"
        )

    if args.out_json:
        args.out_json.parent.mkdir(parents=True, exist_ok=True)
        args.out_json.write_text(json.dumps(all_reports, indent=2), encoding="utf-8")
        print(f"Wrote {args.out_json}")


if __name__ == "__main__":
    main()
