"""Read-only v5 trailer size study on completed eval snapshots."""
import argparse
import sqlite3
from pathlib import Path


def packed_size(data):
    """One bit-width byte per 64-cell block. Verify lossless reconstruction."""
    if not 20 * 576 <= len(data) <= 60 * 576 or len(data) % 576:
        raise ValueError("Invalid v5 motion size")
    size = 0
    for start in range(0, len(data), 64):
        block = data[start:start + 64]
        values = [((b - 128) << 1) ^ ((b - 128) >> 7) for b in block]
        width = max(values).bit_length()
        word = sum(v << (i * width) for i, v in enumerate(values))
        payload = word.to_bytes(8 * width, "little")
        bits = int.from_bytes(payload, "little")
        mask = (1 << width) - 1
        decoded = [(bits >> (i * width)) & mask for i in range(64)]
        if bytes(128 + ((v >> 1) ^ -(v & 1)) for v in decoded) != block:
            raise ValueError("Round trip failed")
        size += 1 + len(payload)
    return size


def report(run):
    path = (run / "scoring-input/dupesift.db").resolve(strict=True)
    db = sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)
    try:
        raw = packed = count = 0
        for blob, in db.execute("SELECT partial_temporal FROM fingerprints "
                                "WHERE partial_temporal IS NOT NULL"):
            if not blob.startswith(b"DPSF\x05\x02"):
                raise ValueError("Expected a v5 partial fingerprint")
            # Align from the end so arbitrary scene/hash bytes cannot
            # accidentally be mistaken for the marker.
            lengths = [n for n in range(20 * 576, 61 * 576, 576)
                       if blob[-n-4:-n] == b"PIP5"]
            if not lengths:
                continue
            if len(lengths) != 1:
                raise ValueError("Ambiguous trailer")
            n = lengths[0]
            count += 1
            raw += n
            packed += packed_size(blob[-n:])
        print(run.name, "trailers", count, "raw", raw, "packed", packed,
              "snapshot_bytes", path.stat().st_size)
    finally:
        db.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", nargs="+", type=Path)
    for folder in parser.parse_args().runs:
        report(folder)
