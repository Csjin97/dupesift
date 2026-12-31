"""Run from repo root after reuse-{1,2}-{a,b,c,d}{1,2}."""
import csv, json, re, sqlite3, sys, collections
from pathlib import Path
from datetime import datetime, timedelta

def get(run):
    p = Path('data/eval') / run
    score, metrics = [json.loads((p/f'{k}.json').read_bytes()) for k in ('score','metrics')]
    db = sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
    rows = db.execute('select path, model_id, sample_count, phashes, scale, blob, dims from files join learned_embeddings on id=file_id').fetchall()
    db.close()
    assert len(rows)==30 and all(r[1]=='student_medium256_ep30_v1-reuse2' for r in rows)
    frames = {Path(r[0]).stem:r[2:] for r in rows}
    fp,tp = [{tuple(sorted(item['pair'])) for item in score[k]} for k in ('fp_list','pos_detected_pairs')]
    lines = (p/'server.out.log').read_text(encoding='utf8').splitlines()
    probe, = [s for s in lines if 'GPU inference check passed elapsed_ms=' in s]
    assert not any('GPU inference check failed' in l or 'retrying on CPU' in l for l in lines)
    assert any('DirectML output reuse trial enabled' in l for l in lines) == (run[-2] in 'cd')
    t = datetime.fromisoformat(probe.split()[0].rstrip('Z'))
    hist = collections.Counter()
    sums = collections.Counter()
    for line in lines:
        if 'rgb_preprocess_ms=' not in line:
            continue
        keys = 'wall_ms ffmpeg_read_wait_ms rgb_preprocess_ms session_wait_ms onnx_infer_ms inferred_frames'
        vals = {k:float(re.search(r'\b'+k+r'=([\d.]+)',line)[1]) for k in keys.split()}
        sums.update(vals)
        sums['count'] += 1
        start = datetime.fromisoformat(line.split()[0].rstrip('Z')) - timedelta(milliseconds=vals['wall_ms'])
        if start >= t:
            sums.update({'post_'+k:v for k,v in vals.items()})
        for n,c in re.findall(r'(\d+):(\d+)/',line.split('batch_hist=')[1]):
            hist[int(n)] += int(c)
    assert sums['count']==30 and sum(n*c for n,c in hist.items())==sums['inferred_frames']
    assert max(hist)==(2 if run[-2] in 'bd' else 16)
    stats = [round(metrics['elapsed_to_idle_seconds'],3),int(re.search(r'elapsed_ms=(\d+)',probe)[1]),len(fp),len(tp),round(metrics['job_peak_committed_bytes']/2**20)]
    stats += [round(sums[k],3) for k in (keys+' post_onnx_infer_ms post_inferred_frames').split()]
    stats.append(' '.join(f'{k}x{v}' for k,v in sorted(hist.items())))
    return fp,tp,frames,stats

w = csv.writer(sys.stdout,lineterminator='\n')
w.writerow('run,idle_s,probe_ms,fp,tp,peak_commit_mib,wall_ms,read_ms,preprocess_ms,session_wait_ms,onnx_ms,frames,post_onnx_ms,post_frames,hist,new_fp,lost_tp,diff_files_vs_a,diff_rows_vs_a,scale_changes_vs_a,diff_files_vs_peer'.split(','))
for ds in '12':
    data = {k:get('reuse-'+ds+'-'+k) for k in ['a1','a2','b1','b2','c1','c2','d1','d2'] if Path('data/eval/reuse-'+ds+'-'+k+'/score.json').exists()}
    for k,(fp,tp,frames,stats) in data.items():
        ref = data.get('a'+k[1],data['a1'])
        other = data.get(k[0]+('2' if k[1]=='1' else '1'))
        changed = rows = scales = 0
        for name,(n,h,s,b,d) in frames.items():
            n0,h0,s0,b0,d0 = ref[2][name]
            assert (n,h,d)==(n0,h0,d0) and len(b)==len(b0)==n*d
            changed += (s,b)!=(s0,b0)
            scales += s!=s0
            rows += sum(b[j:j+d]!=b0[j:j+d] for j in range(0,len(b),d))
        if fp!=ref[0] or tp!=ref[1]:
            print(ds,k,'new',fp-ref[0],'removed',ref[0]-fp,'lost',ref[1]-tp,'gained',tp-ref[1],file=sys.stderr)
        w.writerow([ds+k,*stats,len(fp-ref[0]),len(ref[1]-tp),changed,rows,scales,sum(frames[j]!=other[2][j] for j in frames) if other else ''])
