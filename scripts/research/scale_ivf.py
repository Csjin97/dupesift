"""Generate a real-footage load fixture or summarize a completed eval run (no live DB)."""
import argparse
import collections
import json
import random
import re
import sqlite3
import subprocess
import tempfile
from pathlib import Path


SHOT = 6
SHOT_BYTES = 320 * 192 * 3 // 2 * 6 * SHOT


def playlists(pool, count, length):
    if len(pool) < length:
        raise ValueError("Not enough complete real shots")
    rng = random.Random(7)
    used = []
    for _ in range(count):
        for _ in range(1000):
            plan = rng.sample(pool, length)
            chosen = set(plan)
            if all(len(chosen & earlier) <= length // 5 for earlier in used):
                used.append(chosen)
                yield plan
                break
        else:
            raise ValueError("Too little source footage to limit overlap")


def calibrated_plans(pool, count, length):
    """Each block of twenty has one re-encode and one two-thirds overlap."""
    if length < 6:
        raise ValueError("Need at least six shots per file")
    # Sample sources uniformly so a long interview cannot dominate the pool.
    by_source = collections.defaultdict(list)
    for shot in pool:
        by_source[shot[0]].append(shot)
    if len(by_source) < length:
        raise ValueError("Need at least one distinct source per shot")
    rng = random.Random(17)
    sources = sorted(by_source)
    used = []
    anchor = []
    for i in range(count):
        for _ in range(1000):
            plan = [rng.choice(by_source[src]) for src in rng.sample(sources, length)]
            if i % 20 == 1:
                plan = anchor.copy()
            elif i % 20 == 2:
                kept = anchor[:2 * length // 3]
                blocked = {src for src, _ in anchor}
                rest = [shot for shot in plan if shot[0] not in blocked]
                if len(rest) < length - len(kept):
                    continue
                plan = kept + rest[:length - len(kept)]
            chosen = set(plan)
            family = i // 20 if i % 20 < 3 else None
            if all((family is not None and family == other) or
                   len(chosen & earlier) <= length // 5 for other, earlier in used):
                if i % 20 == 0:
                    anchor = plan
                used.append((family, chosen))
                yield plan
                break
        else:
            raise ValueError("Insufficient source diversity for this count")


def distinct_shots(shots):
    """Keep a single manifest identity for near-identical moving footage."""
    import numpy as np
    buckets = collections.defaultdict(list)
    for identity, frames in shots:
        if np.abs(np.diff(frames, axis=0)).mean() < 3:
            continue
        # Mean distance lower-bounds pixel MAE.
        key = int(frames.mean() // 10)
        if any(np.abs(frames - old).mean() <= 10
               for k in range(key - 1, key + 2) for old in buckets[k]):
            continue
        buckets[key].append(frames)
        yield identity


def raw_shots(tmp, pool):
    import numpy as np
    for src, j in pool:
        raw = np.memmap(tmp / f"{src}.yuv", dtype="u1", mode="r",
                        offset=j * SHOT_BYTES, shape=(36, 320 * 288))
        yield (src, j), raw[1::3, :320*192].reshape(12, 12, 16, 20, 16).mean(
            axis=(2, 4), dtype=np.float32)


def audit(run):
    """Classify strongest non-manifest shot match per reported false pair."""
    import numpy as np
    uri = (run/"scoring-input/dupesift.db").resolve(strict=True).as_uri()
    with sqlite3.connect(uri+"?immutable=1", uri=True) as conn:
        paths = {Path(p).name: Path(p) for p, in conn.execute("SELECT path FROM files")}
    root = next(iter(paths.values())).parent
    spans = {row[0]: row[-1].split(",") for row in
             (line.split("\t") for line in (root/"manifest.tsv").read_text().splitlines())}
    cache = {}

    def shots(name):
        if name not in cache:
            pixels = subprocess.check_output([
                "ffmpeg", "-v", "error", "-threads", "2", "-i", str(paths[name]),
                "-vf", "fps=2,scale=20:12:flags=area,format=gray", "-f", "rawvideo", "-"])
            cache[name] = np.frombuffer(pixels, "u1").reshape(len(spans[name]), 12, 240).astype("f")
        return cache[name]

    counts = collections.Counter()
    shared_seconds = collections.Counter()
    for line in (run/"report.txt").read_text(encoding="utf-8-sig").splitlines():
        if not line.startswith("Partial\t"):
            continue
        _, a, b, *_ = line.split("\t")
        # Count known overlap separately. A handful of shared shots does
        # not make the entire compilation a positive control.
        shared_seconds[SHOT * len(set(spans[a]).intersection(spans[b]))] += 1
        x, y = shots(a), shots(b)
        errors = np.abs(x[:, None] - y).mean(axis=(2, 3))
        errors[np.equal.outer(spans[a], spans[b])] = np.inf
        if not np.isfinite(errors).any():
            counts["manifest-only"] += 1
            continue
        i, j = np.unravel_index(errors.argmin(), errors.shape)
        err = errors[i, j]
        rev = np.abs(x[i] - y[j, ::-1]).mean()
        motion = min(np.abs(np.diff(z, axis=0)).mean() for z in (x[i], y[j]))
        kind = ("moving-copy" if err <= 10 and motion >= 3 and rev > err * 1.5 else
                "static" if motion < 3 and err <= 35 else "uncertain")
        counts[kind] += 1
        print(kind, a, b, spans[a][i], spans[b][j], round(err, 2), round(rev, 2))
    print(counts)
    print("manifest overlap seconds", dict(sorted(shared_seconds.items())))


def generate(out, sources, count=2500, seconds=144, extra_sources=()):
    if seconds <= 0 or seconds % SHOT or count <= 0:
        raise ValueError("Expected a positive count and whole six-second shots")
    videos = sorted({p.resolve() for folder in (sources, *extra_sources)
                     for p in folder.iterdir() if p.is_file() and
                     p.suffix.lower() in {".avi", ".m4v", ".mov", ".mp4", ".webm", ".mkv"}})
    out.mkdir()
    # Normalize once on the output drive. Seek whole frames to avoid GOP-dependent cuts.
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        pool = []
        for i, path in enumerate(videos):
            raw = Path(tmp) / f"{i}.yuv"
            subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-n", "-threads", "2",
                            "-i", str(path), "-map", "0:v:0", "-an", "-filter_threads", "2",
                            "-vf", "fps=6,scale=320:192,format=yuv420p", "-f", "rawvideo",
                            str(raw)], check=True)
            pool.extend((i, j) for j in range(raw.stat().st_size // SHOT_BYTES))
        planner = calibrated_plans if extra_sources else playlists
        if extra_sources:
            pool = list(distinct_shots(raw_shots(Path(tmp), pool)))
        render(out, Path(tmp), planner(pool, count, seconds // SHOT))


def render(out, tmp, plans):
    rows = []
    for i, plan in enumerate(plans):
        codec, encoder, options = [
            ("h264", "libx264", ["-preset", "ultrafast", "-sc_threshold", "0"]),
            ("hevc", "libx265", ["-preset", "ultrafast", "-x265-params",
                                 "pools=1:frame-threads=1:scenecut=0:log-level=error"]),
            ("av1", "libaom-av1", ["-cpu-used", "8", "-usage", "realtime"]),
        ][i % 3]
        gop = 240 if i % 2 else 12
        name = f"{codec}_g{gop}_{i:05}.mp4"
        frames = bytearray()
        spans = []
        for src, j in plan:
            with (tmp / f"{src}.yuv").open("rb") as raw:
                raw.seek(j * SHOT_BYTES)
                frames.extend(raw.read(SHOT_BYTES))
            spans.append(f"src{src}:{j*SHOT*1000}-{(j+1)*SHOT*1000}")
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-n", "-f", "rawvideo",
                        "-pixel_format", "yuv420p", "-video_size", "320x192", "-framerate", "6",
                        "-i", "pipe:0",
                        "-c:v", encoder, *options, "-threads", "2", "-g", str(gop), str(out/name)],
                       input=frames, check=True)
        rows.append(f"{name}\t{codec}_g{gop}\ts{i}\t-\t{','.join(spans)}")
    (out/"manifest.tsv").write_text("\n".join(rows)+"\n", encoding="utf-8")


def summarize(db, lines):
    buckets = [r[0] for r in db.execute(
        "SELECT count(*) n FROM near_band_postings GROUP BY band,band_value ORDER BY n")]
    windows = db.execute("""SELECT coalesce(sum(CASE WHEN sample_count=0 THEN 0
        WHEN sample_count<8 THEN 1 ELSE (sample_count-8)/4+1 END),0)
        FROM learned_embeddings WHERE status='DONE'""").fetchone()[0]
    # Profile logs have no paths. Ambiguous size joins must not bias either GOP cohort.
    cohorts = collections.defaultdict(set)
    for size, path in db.execute("SELECT size_bytes,path FROM files WHERE deleted_at IS NULL"):
        m = re.search(r"_g(12|240)_\d+\.mp4$", path)
        cohorts[size].add(m[1] if m else "unknown")
    totals = collections.Counter()
    profiles = collections.defaultdict(collections.Counter)
    pipeline = collections.defaultdict(collections.Counter)
    codecs = collections.defaultdict(set)
    stages = []
    for line in lines:
        line = re.sub(r"\x1b\[[0-9;]*m", "", line)
        fields = dict(re.findall(r"\b(\w+)=([^\s]+)", line))
        if "split-noref pipeline profile" in line:
            stages.append(fields)
        if "file index stage profile" in line:
            codecs[int(fields["size_bytes"])].add(fields["codec"])
            gops = cohorts.get(int(fields.get("size_bytes", -1)), set())
            gop = next(iter(gops)) if len(gops) == 1 else "unknown"
            p = profiles[f"{fields['codec']}_g{gop}"]
            p["files"] += 1
            p["decode_ms"] += int(fields["decode_ms"])
        if "post-indexing learned pass done" in line:
            totals["learned_input"] += int(fields["verified"])
            totals["learned_pass"] += int(fields["matched"])
            totals["veto_hits"] += int(fields["veto_hits"])
            totals["shared_openings"] += int(fields["shared_openings"])
            if "Ivf" in fields["backend"]:
                totals["ivf_passes"] += 1
                totals["ivf_index_build_ms"] += int(fields["index_build_ms"])
        for key in ("generation_conflicts", "reruns", "ivf_rebuild_us", "near_input", "near_pass",
                    "whole_input", "whole_pass", "partial_input", "partial_pass"):
            if key in fields:
                totals[key] += int(fields[key])
    rates = {k: 1 - totals[k+"_pass"]/totals[k+"_input"]
             for k in ("near", "whole", "partial", "learned") if totals[k+"_input"]}
    for stage in stages:
        size = int(stage.get("size_bytes", -1))
        codec = next(iter(codecs[size])) if len(codecs[size]) == 1 else "unknown"
        gop = next(iter(cohorts[size])) if len(cohorts[size]) == 1 else "unknown"
        p = pipeline[f"{codec}_g{gop}"]
        p["files"] += 1
        for key in ("wall_ms", "ffmpeg_read_wait_ms", "gray_callback_ms", "queue_push_wait_ms",
                    "queue_pop_wait_ms", "rgb_preprocess_ms", "session_wait_ms", "onnx_infer_ms",
                    "inferred_frames", "reused_frames"):
            p[key] += float(stage.get(key, 0))
    for key in ("generation_conflicts", "reruns"):
        totals.setdefault(key, 0)
    return dict(windows=windows, buckets=len(buckets), max_bucket=max(buckets, default=0),
                p99_bucket=buckets[(len(buckets)-1)*99//100] if buckets else 0,
                totals=totals, rejection_fraction=rates, decode_by_codec_and_gop_limit=profiles,
                pipeline_by_codec_and_gop_limit=pipeline)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--generate", type=Path, metavar="NEW_DIR")
    action.add_argument("--report", type=Path, metavar="RUN_DIR")
    action.add_argument("--audit", type=Path, metavar="RUN_DIR")
    parser.add_argument("--sources", type=Path)
    parser.add_argument("--extra-sources", type=Path, action="append", default=[],
                        help="Add a real video directory and enable positive controls (repeatable)")
    parser.add_argument("--count", type=int, default=2500)
    args = parser.parse_args()
    if args.audit:
        audit(args.audit)
    elif args.generate:
        if not args.sources:
            parser.error("--generate requires --sources DIR")
        generate(args.generate, args.sources, args.count, extra_sources=args.extra_sources)
    else:
        path = args.report/"scoring-input/dupesift.db"
        db = sqlite3.connect(path.resolve(strict=True).as_uri()+"?mode=ro&immutable=1", uri=True)
        try:
            with (args.report/"server.out.log").open(encoding="utf-8-sig") as lines:
                print(json.dumps(summarize(db, lines), indent=2))
        finally:
            db.close()
