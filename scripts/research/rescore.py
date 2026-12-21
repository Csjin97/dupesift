"""Regrade existing dev-env runs from isolated DB copies, preserving the original reports."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def pairs(text):
    return Counter(tuple(line.split("\t")[:3]) for line in text.splitlines()
                   if line.startswith(("Exact\t", "Near\t", "Whole\t", "Partial\t")))


def synthetic(old, new):
    before = re.search(r"^== (?:.*기존 )?오탐 (\d+)건 ==$", old, re.M)
    result = re.search(r"진짜 오탐 (\d+)건 / 짧은 공유 (\d+)건 / 기존 오탐 (\d+)건", new)
    if not before or not result:
        raise ValueError("missing negative totals")
    fp, shared, total = map(int, result.groups())
    if fp + shared != total or total != int(before[1]) or pairs(old) != pairs(new):
        raise ValueError("negative pairs changed")
    metrics = {"false_positives": fp, "short_shared": shared, "legacy_total": total}
    for key in ("Dup", "Clip"):
        pattern = rf"^{key}: (\d+)/(\d+).*"
        a, b = (re.search(pattern, text, re.M) for text in (old, new))
        if not a or not b or a[0] != b[0]:
            raise ValueError(f"{key} recall changed")
        metrics[key] = [int(b[1]), int(b[2])]
    for name, key in (("진짜 오탐", "adjacent_fp"), ("짧은 공유", "adjacent_shared")):
        match = re.search(rf"^== {name} \d+건 \(같은 원본 30초 이내 인접 (\d+)건\)", new, re.M)
        if not match:
            raise ValueError(f"missing {key}")
        metrics[key] = int(match[1])
    return metrics


def rescore(run, out, scorers, corpora):
    manifest = read(run / "input-manifest.json")
    corpus = corpora[manifest["corpus"]]
    labels = Path(corpus["manifest"])
    if hashlib.sha256(labels.read_bytes()).hexdigest() != manifest["labelsSHA256"].lower():
        raise ValueError(f"{run.name}: labels changed")
    real = corpus["kind"] == "real"
    out.mkdir()
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        db = Path(tmp) / "dupesift.db"
        source = run / "scoring-input/dupesift.db"
        shutil.copyfile(source, db)
        wal = source.with_name(source.name + "-wal")
        if wal.exists() and wal.stat().st_size:
            shutil.copyfile(wal, db.with_name(db.name + "-wal"))
        cmd = [scorers / ("eval_real.exe" if real else "eval_precision.exe"), db, labels]
        if real:
            cmd.append("--json")
        text = subprocess.check_output(cmd, text=True, encoding="utf-8")
    if real:
        metrics = json.loads(text)
        if metrics != read(run / "score.json"):
            raise ValueError(f"{run.name}: real score changed")
    else:
        metrics = synthetic((run / "report.txt").read_text(encoding="utf-8-sig"), text)
        (out / "report.txt").write_text(text, encoding="utf-8")
    (out / "score.json").write_text(json.dumps(metrics, indent=2, ensure_ascii=False), encoding="utf-8")
    print(run.name, {k: v for k, v in metrics.items() if isinstance(v, (int, float)) or k in ("Dup", "Clip")})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scorers", required=True, type=Path)
    parser.add_argument("--map", required=True, type=Path, action="append")
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("runs", nargs="+", type=Path)
    args = parser.parse_args()
    corpora = {}
    for config in args.map:
        corpora.update(read(config)["corpora"])
    args.out.mkdir(parents=True)
    for run in args.runs:
        rescore(run, args.out / run.name, args.scorers, corpora)


if __name__ == "__main__":
    main()
