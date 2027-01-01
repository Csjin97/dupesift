"""Estimate four-slot scheduling bounds from existing split profiles. No new probes."""
import csv
import datetime
import re
import sys
from pathlib import Path

writer = csv.writer(sys.stdout, lineterminator='\n')
writer.writerow(['run', 'observed_order_ms', 'largest_first_ms', 'oracle_lower_bound_ms',
                 'wall_sum_ms', 'read_wait_sum_ms', 'spawn_sum_ms', 'nut_sum_ms'])
for root in sorted(Path(sys.argv[1]).glob('gray-?c?')):
    tasks = []
    for line in (root / 'server.out.log').read_text('utf8').splitlines():
        if 'split-noref pipeline profile' not in line:
            continue
        fields = {k: float(v) for k, v in re.findall(r'\b(\w+)=([0-9.]+)', line)}
        end = datetime.datetime.fromisoformat(line.split()[0].replace('Z', '+00:00')).timestamp()
        fields['start'] = end * 1000 - fields['wall_ms']
        tasks.append(fields)
    assert len(tasks) == 30
    def makespan(key, reverse):
        slots = [0.] * 4
        for row in sorted(tasks, key=lambda t: t[key], reverse=reverse):
            slots[slots.index(min(slots))] += row['wall_ms']
        return max(slots)
    sums = [sum(row[key] for row in tasks) for key in
            ('wall_ms', 'ffmpeg_read_wait_ms', 'spawn_ms', 'nut_demux_ms')]
    bound = max(sums[0] / 4, max(row['wall_ms'] for row in tasks))
    values = [makespan('start', False), makespan('size_bytes', True), bound, *sums]
    writer.writerow([root.name, *[round(v, 2) for v in values]])
