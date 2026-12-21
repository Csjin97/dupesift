"""Render source, PiP, split-screen, grid and shared-dub control videos for eval."""
import argparse
import collections
import itertools
import sqlite3
import subprocess
from pathlib import Path


def cases():
    for i in range(6):
        yield "source", [i], i
    for i in range(3):
        yield "pip", [i + 3, i], i
        yield "split", [i, i + 3], i
        yield "grid", [i, (i+1) % 3, i+3, (i+1) % 3 + 3], i
        # The audio belongs to a different video and conveys no visual truth.
        yield "dub", [i + 3], i


def generate(out, sources):
    videos = sorted(sources.glob("*The_Green_Interview.webm"))[:3]
    videos += sorted(sources.glob("*Hall_of_Fame*.webm"))[:3]
    if len(videos) != 6:
        raise ValueError("Expected three interview and three Hall of Fame sources")
    out.mkdir()
    rows = []
    for k, (kind, ids, audio) in enumerate(cases()):
        name = f"{kind}_{k:02}.mp4"
        args = ["ffmpeg", "-nostdin", "-xerror", "-v", "error", "-n", "-filter_complex_threads", "2"]
        inputs = list(dict.fromkeys([*ids, audio]))
        for i in inputs:
            args.extend(["-threads", "2", "-ss", "60", "-i", str(videos[i])])
        filters = []
        for j, i in enumerate(ids):
            size = {"pip": "224:126" if j else "640:360", "split": "320:360",
                    "grid": "320:180"}.get(kind, "640:360")
            filters.append(f"[{inputs.index(i)}:v]fps=24,scale={size},setsar=1[v{j}]")
        filters.append({"pip": "[v0][v1]overlay=W-w-12:H-h-12",
                        "split": "[v0][v1]hstack",
                        "grid": "[v0][v1][v2][v3]xstack=inputs=4:layout=0_0|320_0|0_180|320_180"}
                       .get(kind, "[v0]null") + "[out]")
        subprocess.run(args + ["-filter_complex", ";".join(filters), "-map", "[out]", "-map",
                               f"{inputs.index(audio)}:a:0", "-t", "60", "-c:v", "libx264",
                               "-preset", "veryfast", "-threads", "2", "-pix_fmt", "yuv420p",
                               "-c:a", "aac", str(out / name)], check=True)
        spans = ",".join(f"s{i}:60000-120000" for i in ids)
        rows.append(f"{name}\t{kind}\ts{ids[0]}\t-\t{spans}")
    (out/"manifest.tsv").write_text("\n".join(rows)+"\n", encoding="utf-8")


def score(out, db_path):
    # Simultaneous panes occupy the same minute. A sequence scorer would
    # concatenate their durations and miss genuine cross-layout positives.
    entries = {}
    for line in (out/"manifest.tsv").read_text(encoding="utf-8").splitlines():
        name, kind, _, _, spans = line.split("\t")
        entries[name] = kind, set(spans.split(","))
    groups = collections.defaultdict(list)
    db = sqlite3.connect(db_path.resolve(strict=True).as_uri()+"?immutable=1", uri=True)
    try:
        indexed = {Path(p).name for p, in db.execute("SELECT path FROM files WHERE deleted_at IS NULL")}
        if indexed != entries.keys():
            raise ValueError("Snapshot files differ from the manifest")
        for group, path in db.execute("SELECT group_id,path FROM duplicate_group_members JOIN files ON file_id=id"):
            groups[group].append(Path(path).name)
    finally:
        db.close()
    hits = {p for g in groups.values() for p in itertools.combinations(sorted(g), 2)}
    counts = collections.defaultdict(collections.Counter)
    for x, y in itertools.combinations(sorted(entries), 2):
        a, left = entries[x]
        b, right = entries[y]
        positive = bool(left & right)
        found = (x, y) in hits
        counts["+".join(sorted((a,b)))][("TN", "FP", "FN", "TP")[2 * positive + found]] += 1
    for kind, summary in sorted(counts.items()):
        print(kind, dict(summary))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("out", type=Path)
    mode = cli.add_mutually_exclusive_group(required=True)
    mode.add_argument("--sources", type=Path)
    mode.add_argument("--score", type=Path)
    args = cli.parse_args()
    if args.score:
        score(args.out, args.score)
    else:
        generate(args.out, args.sources)
