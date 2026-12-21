"""python scripts/research/long_clips.py NEW_DIR INPUT... (>= 7320s total, FFmpeg on PATH)."""
import argparse
import sqlite3
import subprocess
from pathlib import Path, PureWindowsPath


def encode(inputs, dest, seconds, vf, *, start=0, crf=18):
    args = ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-n", "-ss", str(start)]
    for src in inputs:
        args.extend(["-threads", "2", "-i", str(src)])
    subprocess.run(args + ["-filter_complex", vf, "-an", "-t", str(seconds),
                           "-c:v", "libx264", "-preset", "veryfast", "-crf", str(crf),
                           "-g", "24", "-sc_threshold", "0", "-bf", "0",
                           "-threads", "2", str(dest)], check=True)
    duration = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v:0",
                                        "-show_entries", "stream=duration", "-of", "csv=p=0", str(dest)])
    if abs(float(duration) - seconds) > 0.05:
        raise ValueError(f"short video {dest}, expected {seconds}s")


def cases(seconds):
    for i, length in enumerate((5, 10, 15, 30)):
        for j, effect in enumerate(("clean", "reencode", "crop", "subtitle")):
            # Different positions prevent a sibling clip from rescuing a missed source.
            yield effect, (4*i+j)*seconds//16 + 3, length
        yield "negative", seconds + i*30, length


def generate(out, inputs, seconds=7200):
    if seconds < 544 or len(set(p.resolve() for p in inputs)) != len(inputs):
        raise ValueError("need distinct inputs and >=544s for disjoint clips")
    out.mkdir()
    prefix = "".join(f"[{i}:v:0]setpts=PTS-STARTPTS,fps=24,scale=640:360,setsar=1,"
                     f"format=yuv420p[v{i}];" for i in range(len(inputs)))
    join = "".join(f"[v{i}]" for i in range(len(inputs))) + f"concat=n={len(inputs)}:v=1:a=0"
    master = out / "timeline.mp4"
    encode(inputs, master, seconds + 120, prefix + join)
    # Hold out the final two minutes so negatives never occur in the indexed source.
    source = out / "source.mp4"
    encode([master], source, seconds, "null")
    rows = [f"source.mp4\tlong\tlong\t-\tlong:0-{seconds*1000}"]
    for effect, start, length in cases(seconds):
        name = f"{effect}_{length}.mp4"
        vf = {"crop": "crop=512:288,scale=640:360",
              "subtitle": "drawtext=text='A different day':fontsize=26:fontcolor=white:"
                          "borderw=2:x=(w-tw)/2:y=h-54"}.get(effect, "null")
        if effect == "clean":
            subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-n", "-ss", str(start),
                            "-i", str(source), "-t", str(length), "-c", "copy", str(out/name)], check=True)
        else:
            encode([master if effect == "negative" else source], out/name, length, vf,
                   start=start, crf=32 if effect == "reencode" else 20)
        # Standard scoring has a 10s floor. Keep 5s positives out of its false positives.
        flag = "hard" if length == 5 else "-"
        rows.append(f"{name}\t{effect}_{length}\tlong\t{flag}\tlong:{start*1000}-{(start+length)*1000}")
    master.unlink()
    (out/"manifest.tsv").write_text("\n".join(rows)+"\n", encoding="utf-8")


def score(db):
    groups = {}
    for path, group in db.execute("""
        SELECT f.path,m.group_id FROM files f LEFT JOIN duplicate_group_members m
        ON f.id=m.file_id WHERE f.deleted_at IS NULL
    """):
        memberships = groups.setdefault(PureWindowsPath(path).name, set())
        if group is not None:
            memberships.add(group)
    for effect, _, length in cases(7200):
        name = f"{effect}_{length}.mp4"
        found = bool(groups["source.mp4"] & groups[name])
        yield name, ("FP" if found else "TN") if effect == "negative" else ("TP" if found else "FN")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="new output directory or --score snapshot DB")
    parser.add_argument("inputs", type=Path, nargs="*")
    parser.add_argument("--score", action="store_true", help="score source pairs including 5s clips")
    args = parser.parse_args()
    if args.score:
        db = sqlite3.connect(args.out.resolve(strict=True).as_uri()+"?mode=ro&immutable=1", uri=True)
        try:
            for name, status in score(db):
                print(status, name)
        finally:
            db.close()
    elif args.inputs:
        generate(args.out, args.inputs)
    else:
        parser.error("supply input videos")
