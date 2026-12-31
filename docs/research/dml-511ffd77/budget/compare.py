"""Join the stopped server runs with cycles.py samples. Run from the repository root."""
from pathlib import Path
import csv, json, re, sys, sqlite3
from datetime import datetime
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow('run,ui,limit,slots,threads,gate_max,gate_used_peak,ffmpeg_peak,split_overlap_est,ffmpeg_observed,server_observed,ffmpeg_Gcycles,server_Gcycles,total_Gcycles,idle_s,job_peak_MiB,read_ms,onnx_ms,frames,fp,tp,new_fp,lost_tp,fingerprint_diff,learned_hash_diff,vector_diff,byte_diff'.split(','))
refs={}
for p in sorted(Path('data/eval').glob('budget-???')):
    monitor=Path(sys.argv[1])/(p.name+'.json')
    if not monitor.exists() or not (p/'score.json').exists():continue
    key,k,rep=p.name[-3:]
    m,s,c=[json.loads(f.read_bytes()) for f in (p/'metrics.json',p/'score.json',monitor)]
    log=(p/'server.out.log').read_text(encoding='utf8')
    slots,threads,limit=(2 if k=='b' else 4),(4 if k in 'bc' else 2),(16 if k=='c' else 8)
    assert m['priority_job_applied'] and m['worker_limit']==limit
    assert m['throttle_mode']==dict(e='eco',m='balanced').get(k,'full')
    assert f'decode_slot_cap={slots} ' in log and f'split_decode_threads: Some({threads})' in log
    assert 'GPU inference check passed' in log
    assert c['dupesift-server_count']>=2 and c['ffmpeg_count']>=30
    cap=max(map(int,re.findall(r'decode_conc_cap=(\d+)',log)))
    peak=max(map(int,re.findall(r'decode_conc_in_use=(\d+)',log)))
    profile=[l for l in log.splitlines() if 'ffmpeg_read_wait_ms=' in l]
    assert len(profile)==30
    def val(l,name):return float(re.search(r'\b'+name+r'=([\d.]+)',l)[1])
    events=[]
    for l in profile:
        t=datetime.fromisoformat(l.split()[0].replace('Z','+00:00')).timestamp()
        events.extend([(t-val(l,'wall_ms')/1000,1),(t,-1)])
    active=overlap=0
    for _,delta in sorted(events):
        active+=delta
        overlap=max(overlap,active)
    db=sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
    files={Path(f).stem:(a,b,d,n,h,z,x) for f,a,b,d,n,h,z,x in db.execute(
        'select path,tier1_global,tier2_temporal,partial_temporal,sample_count,phashes,scale,blob '
        'from files join fingerprints as fp on fp.file_id=files.id join learned_embeddings as le on le.file_id=files.id')}
    db.close()
    fp,tp=[{tuple(sorted(row['pair'])) for row in s[col]} for col in ('fp_list','pos_detected_pairs')]
    base,f,t=refs.setdefault(key,(files,fp,tp))
    assert set(files)==set(base) and len(files)==30
    if (fp,tp)!=(f,t):print(p.name,fp-f,f-fp,t-tp,tp-t,file=sys.stderr)
    changes=[sum(x[section]!=base[j][section] for j,x in files.items()) for section in [slice(3),slice(3,5),slice(5,None)]]
    diff=0
    for j,x in files.items():
        assert len(x[-1])==len(base[j][-1])
        if x[-1]!=base[j][-1]:diff+=sum(a!=b for a,b in zip(x[-1],base[j][-1]))
    ff,server=c['ffmpeg_cycles'],c['dupesift-server_cycles']
    w.writerow([p.name,m['throttle_mode'],limit,slots,threads,cap,peak,c['peak_ffmpeg'],overlap,c['ffmpeg_count'],c['dupesift-server_count'],
        *[round(v/1e9,3) for v in (ff,server,ff+server)],round(m['elapsed_to_idle_seconds'],4),round(m['job_peak_committed_bytes']/2**20,1),
        *[round(sum(val(l,q) for l in profile),2) for q in ('ffmpeg_read_wait_ms','onnx_infer_ms','inferred_frames')],
        len(fp),len(tp),len(fp-f),len(t-tp),*changes,diff])
