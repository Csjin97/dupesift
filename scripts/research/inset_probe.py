"""Offline time-shifted inset probe on the spatial fixture. Requires NumPy and ffmpeg."""
import argparse
import itertools
import subprocess
from pathlib import Path

import numpy as np


def descriptor(frames):
    # Integrate spatial blocks then remove static backgrounds by temporal differencing.
    _, h, w = frames.shape
    blocks = frames.reshape(-1, 8, h // 8, 8, w // 8).mean(axis=(2, 4), dtype=np.float32)
    delta = np.diff(blocks.reshape(len(frames), -1), axis=0)
    return delta / np.maximum(40, np.linalg.norm(delta, axis=1, keepdims=True))


def views(path):
    raw = subprocess.check_output([
        "ffmpeg", "-v", "error", "-threads", "2", "-i", str(path), "-an",
        "-vf", "fps=1,scale=96:96:flags=area,format=gray", "-t", "60", "-f", "rawvideo", "-"])
    frames = np.frombuffer(raw, "u1").reshape(-1, 96, 96)
    crops = []
    for scale, margin in itertools.product(range(3, 7), (0, 3)):
        w = h = 8 * scale
        for x, y in itertools.product((margin, 96-w-margin), (margin, 96-h-margin)):
            crops.append(descriptor(frames[:, y:y+h, x:x+w]))
    return descriptor(frames), np.stack(crops)


def score(a, b):
    best = (0.0, 0)
    for shift in range(-5, 6):
        x, y = a[0][max(0, -shift):], b[1][:, max(0, shift):]
        n = min(len(x), y.shape[1])
        if n >= 20:
            corr = (x[:n] * y[:, :n]).sum(axis=2)
            best = max(best, (float(np.median(corr, axis=1).max()), shift))
    return best


def evaluate(root):
    rows = [line.split("\t") for line in (root/"manifest.tsv").read_text().splitlines()]
    features = {row[0]: views(root/row[0]) for row in rows}
    negatives, hits = [], []
    for a, b in itertools.combinations(rows, 2):
        x, y = features[a[0]], features[b[0]]
        value = max(score(x, y), score(y, x))[0]
        if not set(a[-1].split(",")).intersection(b[-1].split(",")):
            negatives.append(value)
        elif a[1] == "source" and b[1] == "pip" and a[-1] == b[-1].split(",")[1]:
            # Trim the real source independently and recover its new offset.
            for shift in (-5, -2, 0, 3, 5):
                result, offset = score((x[0][max(0, shift):], None),
                                       (None, y[1][:, max(0, -shift):]))
                if shift != offset:
                    raise ValueError((a[0], b[0], shift, offset))
                hits.append(result)
    print("shift hits", len(hits), "min", min(hits), "unrelated", len(negatives), "max", max(negatives))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    evaluate(parser.parse_args().fixture)
