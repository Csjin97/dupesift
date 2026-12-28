"""Reproduce the frozen iv-20261227-v2 product validation from the repository root."""
import csv
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path("data/eval/real/iv-v2")
RAW = ROOT / "sources"
LIB = ROOT / "library"
TOOLS = Path(os.environ.get("DUPESIFT_GEN_FFMPEG_DIR", "."))


def rows(name):
    with (ROOT / f"server-{name}.tsv").open(encoding="utf-8-sig") as stream:
        return list(csv.DictReader(stream, delimiter="\t"))


def download():
    RAW.mkdir(parents=True, exist_ok=True)
    for name in ("sources", "pairs", "gt"):
        data = subprocess.check_output(["git", "show", f"3d16b427:validation-20261227/server-{name}.tsv"])
        (ROOT / f"server-{name}.tsv").write_bytes(data)
    failures = []
    for s in rows("sources"):
        path = RAW / s["filename"]
        assert path.parent == RAW and s["download_url"].startswith("https://upload.wikimedia.org/")
        tmp = path if path.exists() else path.with_suffix(".part")
        if not path.exists():
            result = subprocess.run(["curl", "-fsS", "--retry", "3", "--max-time", "600",
                                     "-o", str(tmp), s["download_url"]])
            if result.returncode:
                failures.append(s["source_id"])
                continue
        with tmp.open("rb") as f:
            if tmp.stat().st_size != int(s["bytes"]) or hashlib.file_digest(f, "sha1").hexdigest() != s["sha1"]:
                failures.append(s["source_id"])
                continue
        if tmp != path:
            tmp.rename(path)
        print(path.name, flush=True)
    if failures:
        raise SystemExit(f"Unverified: {failures}")


def clip_id(pair, side):
    if side == "b" and pair["edit_b"] != "none":
        return pair["pair_id"] + "-b"
    return f'{pair["source_"+side]}-{pair[side+"_start"]}-{pair[side+"_end"]}'


def probe(path):
    return json.loads(subprocess.check_output([
        str(TOOLS / "ffprobe"), "-v", "error", "-show_streams", "-show_format",
        "-of", "json", str(path)]))


def render():
    LIB.mkdir(parents=True, exist_ok=True)
    sources = {s["source_id"]: RAW / s["filename"] for s in rows("sources")}
    info = {}
    for sid, path in sources.items():
        if not path.exists() and "--available" in sys.argv:
            continue
        streams = probe(path)["streams"]
        video = next(s for s in streams if s["codec_type"] == "video")
        info[sid] = (video["width"], video["height"], any(s["codec_type"] == "audio" for s in streams))
    jobs = {}
    for p in rows("pairs"):
        for side in ("a", "b"):
            jobs[clip_id(p, side)] = (p, side)
    assert len(jobs) == 995
    for i, (name, (p, side)) in enumerate(jobs.items()):
        out = LIB / (name + ".mp4")
        if out.exists():
            continue
        sid = p["source_" + side]
        if sid not in info or p["source_a"] not in info:
            continue
        edit = "none" if side == "a" else p["edit_b"]
        start = p[side + "_start"]
        n = int(p[side + "_end"]) - int(start)
        length = n if side == "a" else int(p["output_b_seconds"])
        w, h, audio = info[sid]
        w, h = w // 2 * 2, h // 2 * 2
        cmd = [str(TOOLS / "ffmpeg"), "-v", "error", "-nostdin", "-y", "-filter_complex_threads", "2"]

        def add(src, pos, secs):
            cmd.extend(["-threads", "3", "-ss", str(pos), "-t", str(secs), "-i", str(sources[src])])

        def coord(x, size=h):
            return (x * size + 128) // 256

        def stripe(lo, hi):
            return f",drawbox=x=0:y={coord(lo)}:w=iw:h={coord(hi)-coord(lo)}:color=black:t=fill"

        def audio_input(idx, has, secs):
            base = f"[{idx}:a:0]aresample=48000:async=1:first_pts=0,aformat=channel_layouts=stereo" if has else "anullsrc=r=48000:cl=stereo"
            return f"{base},apad,atrim=duration={secs},asetpts=PTS-STARTPTS"

        add(sid, start, n)
        vf = f"[0:v:0]fps=24:start_time=0,scale={w}:{h}:flags=bilinear,setsar=1,format=yuv444p"
        af = audio_input(0, audio, n) if audio else ""
        nums = list(map(int, re.findall(r"\d+", edit)))
        if edit.startswith("mask_left"):
            vf += f",drawbox=x=0:y=0:w={coord(nums[0],w)}:h=ih:color=black:t=fill"
        elif edit.startswith("band"):
            band, t, duration = nums
            if band:
                vf += stripe(240-band, 240)
            vf += (f",split[x][y];[x]trim=end={t},tpad=stop_duration={duration}:color=black[x1];"
                   f"[y]trim=start={t},setpts=PTS-STARTPTS[y1];[x1][y1]concat=n=2:v=1:a=0")
            if audio:
                af += (f",asplit[u][v];[u]atrim=end={t},apad=pad_dur={duration}[u1];"
                       f"[v]atrim=start={t},asetpts=PTS-STARTPTS[v1];[u1][v1]concat=n=2:v=0:a=1")
        elif edit.startswith("replace_from_A"):
            d, size, t, edge, lo, hi = nums
            a = p["source_a"]
            aw, ah, aa = info[a]
            add(a, int(p["a_start"])+d, size)
            x, y = coord(edge, aw), coord(edge, ah)
            vf += (f"[bg];[1:v:0]fps=24:start_time=0,crop={aw-2*x}:{ah-2*y}:{x}:{y}:exact=1,"
                   f"scale={w}:{h}:flags=bilinear,setsar=1,format=yuv444p{stripe(lo,hi)},"
                   f"setpts=PTS-STARTPTS+{t}/TB[patch];[bg][patch]overlay=format=yuv444:eof_action=pass:"
                   f"enable='gte(t,{t})*lt(t,{t+size})'")
            if aa or audio:
                af = (audio_input(0, audio, n) + f",asplit[u][v];[u]atrim=end={t}[u1];"
                      f"[v]atrim=start={t+size},asetpts=PTS-STARTPTS[v1];"
                      + audio_input(1, aa, size) + "[mid];[u1][mid][v1]concat=n=3:v=0:a=1")
        elif edit != "none":
            raise ValueError(edit)
        # Some source files end a fraction of a second before a whole-second cut.
        # The output -t discards all padding except that subsecond tail.
        graph = vf + ",format=yuv420p,tpad=stop_mode=clone:stop_duration=0.5[out]" + (";" + af + "[ao]" if af else "")
        cmd += ["-filter_complex", graph, "-map", "[out]"]
        if af:
            cmd += ["-map", "[ao]", "-c:a", "aac", "-b:a", "128k"]
        tmp = ROOT / "render.mp4"
        subprocess.run(cmd + ["-c:v", "libx264", "-threads", "4", "-preset", "veryfast",
                              "-crf", "18", "-t", str(length), str(tmp)], check=True)
        streams = probe(tmp)["streams"]
        if int(streams[0]["nb_frames"]) != length*24:
            raise ValueError((name, streams[0]["nb_frames"], length))
        tmp.replace(out)
        if i % 50 == 0:
            print(i, name, flush=True)


def score(db, trace):
    con = sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)
    p = rows("pairs")
    ids = {Path(path).stem: fid for fid, path in con.execute("SELECT id,path FROM files WHERE deleted_at IS NULL")}
    expected = {clip_id(pair, side) for pair in p for side in ("a", "b")}
    assert set(ids) == expected and len(ids) == 995
    sources = {s["source_id"]: s["group"] for s in rows("sources")}
    segments = Counter(r["pair_id"] for r in rows("gt"))
    assert len(p) == 800 and len(segments) == 300 and sum(segments.values()) == 400
    events = subprocess.check_output(["git", "show", "3d16b427:validation-20261227/events-v2.csv"])
    fp = {r["pair"] for r in csv.DictReader(events.decode("utf-8-sig").splitlines())
          if r["model"] == "P" and r["precision"] == "float" and r["event"] == "FP"}
    assert len(fp) == 185
    print("inventory", con.execute("""SELECT f.duration_ms, e.status, COUNT(*), COUNT(t.tier2_temporal),
          COUNT(t.partial_temporal), MIN(e.sample_count), MAX(e.sample_count)
          FROM files f LEFT JOIN fingerprints t ON f.id=t.file_id
          LEFT JOIN learned_embeddings e ON f.id=e.file_id GROUP BY 1,2""").fetchall())
    groups = defaultdict(set)
    for a,b,origin,trust in con.execute("""SELECT a.file_id,b.file_id,g.origin,g.trust_level
              FROM duplicate_group_members a JOIN duplicate_group_members b ON a.group_id=b.group_id
              JOIN duplicate_groups g ON g.id=a.group_id WHERE a.file_id<b.file_id"""):
        groups[a,b].add(f"{origin}-{trust}")
    edges = {tuple(sorted(pair)) for pair in con.execute("SELECT file_a,file_b FROM similarity_edges")}
    learned = {(a,b):(m,v) for a,b,m,v in con.execute("SELECT file_a,file_b,matched,veto_hit FROM learned_relations")}
    stages = defaultdict(set)
    if trace:
        for stage, a, b in re.findall(r"IV (\w+) (\d+) (\d+)", trace.read_text(encoding="utf-8-sig")):
            stages[tuple(sorted((int(a),int(b))))].add(stage)
    results = []
    for r in p:
        kind = r["kind"]
        key = r["pair_id"]
        assert segments[key] == (2 if kind=="insert" else int(r["positive"]))
        a,b = (clip_id(r,s) for s in ("a","b"))
        pair = tuple(sorted((ids[a],ids[b])))
        assert pair[0] != pair[1]
        hit = bool(groups[pair])
        verdict = ("TP" if hit else "FN") if int(r["positive"]) else ("FP" if hit else "TN")
        m,v = learned.get(pair,(0,0))
        results.append(dict(pair_id=key,kind=kind,group=sources[r["source_a"]],a=a,b=b,
                            verdict=verdict,grouped=int(hit),direct=int(pair in edges),
                            origin=",".join(sorted(groups[pair])),frame_fp=int(key in fp),
                            relation=int(pair in learned),matched=m,veto=v,
                            stages=" ".join(sorted(stages[pair]))))
    with (ROOT/"results.tsv").open("w",encoding="utf-8",newline="") as out:
        writer=csv.DictWriter(out,fieldnames=list(results[0]),delimiter="\t")
        writer.writeheader()
        writer.writerows(results)
    with (ROOT / "pairs.tsv").open("w", encoding="utf-8", newline="") as out:
        writer = csv.writer(out, delimiter="\t", lineterminator="\n")
        writer.writerow(["pair_id", "verdict", "frame_fp", "podium_stage"])
        for row in results:
            stage = "-"
            if row["kind"] == "podium" and trace:
                flags = row["stages"].split()
                if "learned_candidate" not in flags:
                    raise ValueError(f"Missing replay candidate for {row['pair_id']}")
                if row["grouped"]:
                    stage = "grouped"
                elif "learned_align" not in flags:
                    stage = "alignment"
                elif "learned_initial" not in flags:
                    stage = "initial_veto"
                elif "audio_reject" in flags:
                    stage = "audio"
                else:
                    stage = "other"
            writer.writerow([row["pair_id"], row["verdict"], row["frame_fp"], stage])
    counts=defaultdict(Counter)
    for r in results:
        for g in ("all",r["group"]):
            counts[r["kind"],g][r["verdict"]] += 1
    for k,v in sorted(counts.items()):
        print(*k,dict(v))
    podium = [r for r in results if r["kind"]=="podium"]
    assert len({r[s] for r in podium for s in ("a","b")})==30
    for part in (podium,[r for r in podium if r["frame_fp"]]):
        print("podium",len(part),Counter(t for r in part for t in r["stages"].split()),
              {k:sum(r[k] for r in part) for k in ("grouped","direct","relation","matched","veto")})


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    if sys.argv[1] == "download":
        download()
    elif sys.argv[1] == "render":
        render()
    elif sys.argv[1] == "score":
        score(Path(sys.argv[2]), Path(sys.argv[3]) if len(sys.argv) > 3 else None)
    else:
        raise SystemExit("Use download, render, or score DB [TRACE]")
