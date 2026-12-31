"""Run at the server evaluation root after dml2-{1,2}-{32,16}-{a,b}."""
import csv, json, re, sqlite3, sys
from pathlib import Path
from datetime import datetime, timedelta

w = csv.writer(sys.stdout,lineterminator='\n')
keys = 'wall_ms ffmpeg_read_wait_ms rgb_preprocess_ms session_wait_ms onnx_infer_ms inferred_frames'.split()
w.writerow(['run','idle_s','probe_ms','FP','TP','commit_MiB','before','overlap','after',*keys,'after_wall_ms','after_onnx_ms','after_frames','prep_pct','input_wait_pct'])
for dataset in '12':
    ref = None
    for model in ('32','16'):
        for rep in 'ab':
            p = Path('data/eval') / f'dml2-{dataset}-{model}-{rep}'
            score, metrics = [json.loads((p/f'{k}.json').read_bytes()) for k in ('score','metrics')]
            db = sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
            rows = db.execute('select path, model_id, sample_count, phashes from files join learned_embeddings on id=file_id').fetchall()
            db.close()
            assert len(rows)==30 and all(r[1]=='student_medium256_ep30_v1'+('_fp16_eval' if model=='16' else '')+'-reuse2' for r in rows)
            frames = {Path(r[0]).stem:r[2:] for r in rows}
            fp,tp = [{tuple(sorted(item['pair'])) for item in score[k]} for k in ('fp_list','pos_detected_pairs')]
            if ref is None:
                ref = fp,tp,frames
            assert frames == ref[2]
            if fp!=ref[0] or tp!=ref[1]:
                print(p.name,'new',fp-ref[0],'removed',ref[0]-fp,'lost',ref[1]-tp,'gained',tp-ref[1],file=sys.stderr)
            lines = (p/'server.out.log').read_text(encoding='utf8').splitlines()
            probe, = [s for s in lines if 'GPU inference check passed elapsed_ms=' in s]
            def stamp(s):
                return datetime.fromisoformat(s.split()[0].rstrip('Z'))
            t = stamp(probe)
            phases = [[],[],[]]
            for line in lines:
                if 'rgb_preprocess_ms=' not in line:
                    continue
                vals = {k:float(re.search(r'\b'+k+r'=([\d.]+)',line)[1]) for k in keys}
                end = stamp(line)
                phases[0 if end<t else 1 if end-timedelta(milliseconds=vals['wall_ms'])<t else 2].append(vals)
            allrows = sum(phases,[])
            assert len(allrows)==30
            def total(k,group=allrows):
                return round(sum(v[k] for v in group),3)
            w.writerow([p.name,round(metrics['elapsed_to_idle_seconds'],3),re.search('elapsed_ms=(\\d+)',probe)[1],len(fp),len(tp),round(metrics['job_peak_committed_bytes']/2**20),*map(len,phases),*map(total,keys),*[total(k,phases[2]) for k in ('wall_ms','onnx_infer_ms','inferred_frames')],*[round(total(k)/total('wall_ms')*100,3) for k in ('rgb_preprocess_ms','ffmpeg_read_wait_ms')]])
