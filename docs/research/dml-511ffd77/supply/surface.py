"""Check timestamps and payloads for HEVC Main10 NV12 fallback versus P010."""
import csv
import hashlib
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import time

ff = Path(os.environ['DUPESIFT_FFMPEG_DIR']) / 'ffmpeg.exe'
writer = csv.writer(sys.stdout, lineterminator='\n')
writer.writerow(['set', 'clip', 'round', 'route', 'ms', 'gray', 'rgb', 'timed_sha256'])
reset = 'setparams=color_primaries=unknown:color_trc=unknown'


def trial(path, direct):
    args = [ff, '-nostdin', '-v', 'error', '-skip_frame', 'noref', '-hwaccel', 'd3d11va']
    download = ''
    if direct:
        args += ['-hwaccel_output_format', 'd3d11']
        download = 'hwdownload,format=p010le,'
    graph = ('[0:V:0]setpts=PTS-STARTPTS,split=2[g][r];'
             f"[g]select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',{download}{reset},format=gray[gray];"
             f'[r]fps=1,{download}{reset},scale=256:256[rgb]')
    args += ['-threads:v', '2', '-i', path, '-filter_complex', graph, '-filter_complex_threads', '1',
             '-filter_threads', '1', '-map', '[gray]', '-map', '[rgb]', '-an', '-sn', '-dn',
             '-c:v', 'rawvideo', '-pix_fmt:v:0', 'gray', '-fps_mode:v:0', 'passthrough',
             '-pix_fmt:v:1', 'rgb24', '-threads:v', '1', '-f', 'framehash', '-hash', 'sha256', 'pipe:1']
    start = time.perf_counter()
    result = sp.run(args, timeout=120, capture_output=True, creationflags=sp.BELOW_NORMAL_PRIORITY_CLASS)
    elapsed = (time.perf_counter() - start) * 1000
    if result.returncode:
        raise RuntimeError(f'{path.stem} failed on route {direct}')
    lines = result.stdout.splitlines()
    counts = [sum(row.startswith(prefix) for row in lines) for prefix in (b'0,', b'1,')]
    if not all(counts):
        raise RuntimeError('missing frames')
    return elapsed, counts, hashlib.sha256(b'\n'.join(sorted(lines))).hexdigest()


for ds in [1, 2]:
    for path in sorted((Path(sys.argv[1]) / f'gpu-synth-0{ds}' / 'videos').glob('*.mp4')):
        info = sp.run([ff.with_name('ffprobe.exe'), '-v', 'error', '-select_streams', 'V:0',
                       '-show_entries', 'stream=codec_name,pix_fmt', '-of', 'json', path],
                      capture_output=True, check=True, creationflags=sp.BELOW_NORMAL_PRIORITY_CLASS)
        stream = json.loads(info.stdout)['streams'][0]
        if (stream['codec_name'], stream['pix_fmt']) != ('hevc', 'yuv420p10le'):
            continue
        ref = None
        for index, direct in enumerate([False, True, True, False]):
            ms, counts, digest = trial(path, direct)
            writer.writerow([ds, path.stem, index // 2 + 1, 'p010' if direct else 'auto',
                             round(ms, 2), *counts, digest])
            sys.stdout.flush()
            if ref is not None and digest != ref:
                raise RuntimeError(f'output changed on {ds}/{path.stem}')
            ref = digest
