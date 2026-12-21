"""Render reference/derivative pairs and evaluate actual persisted archival picks."""
import argparse
import csv
import json
import os
from pathlib import Path, PureWindowsPath
import sqlite3
import subprocess

SOURCES = ("BigBuckBunny_640x360", "tears_of_steel_720p", "ED_1024",
           "Alanna_Mitchell%2C_The_Green_Interview", "Internet_Hall_of_Fame_2014-_Paul_Vixie")
# Every derivative is made from the encoded reference, never independently
# from the raw input. This fixes the direction of information loss.
CASES = {
    "upscale": ("scale=iw*2:ih*2:flags=bicubic", 17),
    "oversharpen": ("unsharp=7:7:2.5:5:5:0", 17),
    "reencode": ("null", 34),
    "downscale": ("scale=iw/2:ih/2:flags=lanczos", 18),
    "mild_reencode": ("null", 25),
}


def extra_pairs(ffmpeg, inputs, out, rows, truth):
    # The two synthetic stereo channels carry independent information.
    cases = ("channels", "sample_rate", "audio_bitrate", "audio_tracks", "subtitles",
             "color_tags", "hdr_pq", "blocking", "ringing", "aligned_frames")
    for i, case in enumerate(cases):
        src = SOURCES[i % len(SOURCES)]
        start = 180 + 30 * (i // len(SOURCES))
        names = [f"x{i:02}_{k}.mp4" for k in range(2)]
        original, derivative = names[::(-1 if i % 2 else 1)]
        base = [str(ffmpeg), "-v", "error", "-nostdin", "-xerror", "-n"]
        ref = base + ["-ss", str(start), "-i", str(inputs[src])]
        child = base + ["-i", str(out/original), "-map", "0:v:0"]
        vf = "fps=24,scale=640:360,setsar=1"
        if case in cases[:4]:
            ref += ["-f", "lavfi", "-i", "aevalsrc=0.2*sin(880*PI*t)|0.2*sin(1100*PI*t):s=48000"]
            if case == "audio_tracks":
                ref += ["-f", "lavfi", "-i", "sine=frequency=700"]
            ref += ["-map", "0:v:0", "-map", "1:a", "-c:a", "aac", "-b:a", "192k"]
            if case == "audio_tracks":
                ref += ["-map", "2:a"]
            child += ["-c:v", "copy", "-map", "0:a:0"]
            child += {"channels": ["-ac", "1", "-b:a", "192k"],
                      "sample_rate": ["-ar", "24000", "-b:a", "192k"],
                      "audio_bitrate": ["-b:a", "48k"], "audio_tracks": ["-c:a", "copy"]}[case]
        elif case == "subtitles":
            ref += ["-f", "srt", "-i", "pipe:0", "-map", "0:v:0", "-map", "1:s", "-c:s", "mov_text"]
            child += ["-c:v", "copy"]
        elif case in ("hdr_pq", "color_tags"):
            hdr = case == "hdr_pq"
            prim, trc, matrix = ("bt2020", "smpte2084", "bt2020nc") if hdr else ("bt709",)*3
            if hdr:
                # Synthetic PQ conversion, not a native HDR master.
                vf += ",zscale=pin=709:tin=709:min=709:p=2020:t=smpte2084:m=2020_ncl,format=yuv420p10le"
            ref += ["-color_primaries", prim, "-color_trc", trc, "-colorspace", matrix]
            child += ["-c:v", "copy", "-bsf:v",
                      "h264_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2",
                      "-color_primaries", "unknown", "-color_trc", "unknown", "-colorspace", "unknown"]
        else:
            effect = {"blocking": "null", "ringing": "unsharp=9:9:3", "aligned_frames": "gblur=sigma=2"}[case]
            child += ["-vf", effect, "-c:v", "libx264", "-crf", "44" if case == "blocking" else "17"]
        end = ["-t", "16", "-threads", "2", "-preset", "veryfast"]
        subprocess.run(ref + ["-an"]*(case not in cases[:4]) +
                       ["-vf", vf, "-c:v", "libx264", "-crf", "17", *end, str(out/original)],
                       input=b"1\n00:00:00,000 --> 00:00:12,000\nReference\n\n", check=True)
        subprocess.run(child + end + [str(out/derivative)], check=True)
        for name in names:
            rows.append(f"{name}\t{case}\t{src}\t-\t{src}:{start*1000}-{(start+16)*1000}")
        truth.append((case, original, derivative))
        if case in ("blocking", "ringing", "aligned_frames"):
            comparison = subprocess.run(
                [str(ffmpeg), "-nostdin", "-i", str(out/original), "-i", str(out/derivative),
                 "-lavfi", "ssim", "-f", "null", "-"], capture_output=True, check=True)
            score = comparison.stderr.rsplit(b" All:", 1)[1].split()[0]
            print(case, "aligned SSIM", float(score))


def generate(root, config, extended=False):
    tools = Path(os.environ.get("DUPESIFT_GEN_FFMPEG_DIR") or root / "ffmpeg")
    ffmpeg = tools / ("ffmpeg.exe" if os.name == "nt" else "ffmpeg")
    inputs = {p.stem: p for p in (root / "sources").iterdir()}
    out = root / "corpus_keep_quality"
    out.mkdir(exist_ok=False)

    def encode(src, dst, vf, crf, start=0):
        subprocess.run([str(ffmpeg), "-nostdin", "-v", "error", "-xerror", "-n",
                        "-ss", str(start), "-i", str(src), "-t", "16", "-map", "0:v:0",
                        "-an", "-vf", vf, "-pix_fmt", "yuv420p", "-c:v", "libx264",
                        "-preset", "veryfast", "-crf", str(crf), "-threads", "2", str(dst)], check=True)

    rows, truth = [], []
    for i, src in enumerate(SOURCES):
        for j, (case, (vf, crf)) in enumerate(CASES.items()):
            start = 30 + 30 * j
            pair = f"q{i:02}_{j:02}"
            # Alternate ordering so a tie on file id cannot win all pairs.
            names = [f"{pair}_{k}.mp4" for k in range(2)]
            if (i + j) % 2:
                names.reverse()
            original, derivative = names
            encode(inputs[src], out / original, "fps=24,scale=640:360,setsar=1", 17, start)
            encode(out / original, out / derivative, vf, crf)
            for name in names:
                rows.append(f"{name}\t{case}\t{src}\t-\t{src}:{start*1000}-{(start+16)*1000}")
            truth.append((case, original, derivative))
    if extended:
        extra_pairs(ffmpeg, inputs, out, rows, truth)
    manifest = out / "manifest.tsv"
    manifest.write_text("\n".join(rows) + "\n", encoding="utf-8")
    with (out / "keep.tsv").open("w", encoding="utf-8", newline="") as f:
        csv.writer(f, delimiter="\t").writerows(truth)
    mapping = json.loads(config.read_text(encoding="utf-8-sig"))
    mapping["corpora"]["keep_quality"] = dict(kind="synthetic", path=str(out), manifest=str(manifest))
    with (root / "keep-quality-config.json").open("x", encoding="utf-8") as f:
        json.dump(mapping, f, indent=2)
    print(f"{len(truth)} pairs in {out}")


def evaluate(db, truth, families=None):
    # Keep the original per-pair denominator. A multi-pair group can preserve
    # any reference in its source family, even from a different time range.
    families = families or {}
    originals = {original for _, original, _ in truth}
    members = {}
    for gid, level, best, file_id, path in db.execute("""
        SELECT g.id, g.trust_level, g.best_file_id, f.id, f.path
        FROM duplicate_groups g JOIN duplicate_group_members m ON m.group_id=g.id
        JOIN files f ON f.id=m.file_id WHERE f.deleted_at IS NULL
    """):
        members.setdefault(gid, (level, best, {}))[2][PureWindowsPath(path).name] = file_id
    priority = {"EXACT": 0, "VERY_LIKELY": 1, "POSSIBLE": 2}
    for case, original, derivative in truth:
        matches = [(priority[level], gid, best, files) for gid, (level, best, files) in members.items()
                   if original in files and derivative in files]
        if not matches:
            yield case, original, "missing"
            continue
        _, _, best, files = min(matches)
        family = families.get(original)
        if len(files) > 2 and (not family or any(families.get(name) != family for name in files)):
            yield case, original, "mixed"
        elif best is None:
            yield case, original, "unset"
        else:
            kept = any(fid == best and name in originals for name, fid in files.items())
            yield case, original, "correct" if kept else "wrong"


def score(root, database):
    with (root / "corpus_keep_quality/keep.tsv").open(encoding="utf-8") as f:
        truth = list(csv.reader(f, delimiter="\t"))
    if not truth:
        raise ValueError("empty keep.tsv")
    with (root / "corpus_keep_quality/manifest.tsv").open(encoding="utf-8") as f:
        families = {row[0]: row[2] for row in csv.reader(f, delimiter="\t")}
    with sqlite3.connect(database.resolve().as_uri() + "?mode=ro", uri=True) as db:
        results = list(evaluate(db, truth, families))
    for case, name, status in results:
        if status != "correct":
            print(case, name, status)
    for case in sorted({r[0] for r in results}) + [None]:
        statuses = [s for key, _, s in results if case is None or key == case]
        print(case or "total", len(statuses), {s: statuses.count(s) for s in
              ("correct", "wrong", "missing", "mixed", "unset")})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="data/eval root")
    parser.add_argument("--extended", action="store_true", help="include track, HDR and artifact pairs")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--generate", type=Path, metavar="DEV_ENV_CONFIG")
    action.add_argument("--score", type=Path, metavar="SCORING_DB")
    args = parser.parse_args()
    if args.generate:
        generate(args.root.resolve(), args.generate, args.extended)
    else:
        score(args.root.resolve(), args.score)
