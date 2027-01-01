"""Warm-cache sequential RGB-only FFmpeg controls. Pass the real-corpus parent."""
import csv
import hashlib
import os
from pathlib import Path
import statistics
import subprocess as sp
import sys
import time

ff = Path(os.environ['DUPESIFT_FFMPEG_DIR']) / 'ffmpeg.exe'
root = Path(sys.argv[1])
writer = csv.writer(sys.stdout, lineterminator='\n')
writer.writerow(['set', 'clip', 'codec', 'round', 'mode', 'ms', 'rgb_bytes', 'rgb_sha256'])
reset = 'setparams=color_primaries=unknown:color_trc=unknown'


def measure(path, mode):
    args = [ff, '-v', 'error', '-nostdin']
    if mode != 'copy':
        args += ['-skip_frame', 'noref', '-threads:v', '2']
    if mode in ('auto', 'nv12', 'p010le'):
        args += ['-hwaccel', 'd3d11va']
    download = ''
    if mode in ('nv12', 'p010le'):
        args += ['-hwaccel_output_format', 'd3d11']
        download = f'hwdownload,format={mode},'
    args += ['-i', path, '-an', '-sn', '-dn']
    if mode in ('copy', 'decode'):
        args += ['-map', '0:V:0']
        if mode == 'copy':
            args += ['-c:v', 'copy']
        args += ['-f', 'null', '-']
    else:
        graph = f'[0:V:0]setpts=PTS-STARTPTS,fps=1,{download}{reset},scale=256:256[rgbout]'
        args += ['-filter_complex', graph, '-filter_complex_threads', '1',
                 '-filter_threads', '1', '-map', '[rgbout]', '-c:v:0', 'rawvideo',
                 '-pix_fmt:v:0', 'rgb24', '-threads:v', '1', '-f', 'nut', 'pipe:1']
    start = time.perf_counter()
    proc = sp.run(args, stdout=sp.DEVNULL if mode == 'discard' else sp.PIPE,
                  stderr=sp.PIPE, timeout=90, creationflags=sp.BELOW_NORMAL_PRIORITY_CLASS)
    ms = (time.perf_counter() - start) * 1000
    if proc.returncode:
        if mode == 'nv12' and b'Invalid output format nv12' in proc.stderr:
            return ms, 0, 'NV12_REJECTED'
        raise RuntimeError(f'{mode} failed, exit {proc.returncode}')
    if not proc.stdout:
        return ms, 0, ''
    rgb = sp.run([ff, '-v', 'error', '-i', 'pipe:0', '-map', '0:v:0', '-c', 'copy',
                  '-f', 'rawvideo', 'pipe:1'], input=proc.stdout, capture_output=True,
                 timeout=30, creationflags=sp.BELOW_NORMAL_PRIORITY_CLASS)
    assert not rgb.returncode and rgb.stdout and len(rgb.stdout) % (256 * 256 * 3) == 0
    return ms, len(rgb.stdout), hashlib.sha256(rgb.stdout).hexdigest()


startup = []
for _ in range(7):
    start = time.perf_counter()
    sp.run([ff, '-version'], capture_output=True, check=True, creationflags=sp.BELOW_NORMAL_PRIORITY_CLASS)
    startup.append((time.perf_counter() - start) * 1000)
writer.writerow(['', '', '', '', 'version_median', round(statistics.median(startup), 2), 0, ''])
for ds, key, codec in [(1, 'orig00', 'h264'), (2, 'orig07', 'hevc'),
                       (1, 'orig12', 'hevc'), (2, 'orig13', 'av1')]:
    path = next((root / f'gpu-synth-0{ds}' / 'videos').glob(key + '.*'))
    path.read_bytes()
    modes = ['copy', 'decode', 'discard', 'pipe']
    if codec == 'hevc':
        modes += ['nv12', 'auto', 'p010le']
    for trial, order in enumerate((modes, modes[::-1], modes[:4]), 1):
        if '--controls-only' in sys.argv and trial != 3:
            continue
        for mode in order:
            elapsed, size, digest = measure(path, mode)
            writer.writerow([ds, key, codec, trial, mode, round(elapsed, 2), size, digest])
            sys.stdout.flush()
