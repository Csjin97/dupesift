"""Compare feed-{1,2}-{2,4,h}-{a,b} runs with the first 2-thread run."""
import sqlite3, json, re, csv, sys, collections
from pathlib import Path

fields = 'wall_ms ffmpeg_read_wait_ms nut_demux_ms gray_callback_ms queue_push_wait_ms post_eof_infer_wait_ms onnx_infer_ms session_wait_ms inferred_frames'.split()
fb = 'files_decoded surface_retry hardware_to_software hardware_to_software_partway timestamp_grid split_to_standard native_to_ffmpeg'.split()
w = csv.writer(sys.stdout,lineterminator='\n')
w.writerow(['run','idle_s','commit_mib','fp','tp','new_fp','lost_tp','phash_changed','embedding_changed',*fields,*fb,'hevc_read','av1_read','h264_read'])
for ds in '12':
    src = Path(sys.argv[1])/('gpu-synth-0'+ds)
    meta = json.loads((src/'inventory.json').read_bytes())
    ids = {f.stat().st_size:f.stem for f in (src/'videos').iterdir()}
    assert len(ids)==len(meta)==30
    base = None
    prefix = sys.argv[2] if len(sys.argv)>2 else 'feed'
    for p in sorted(Path('data/eval').glob(prefix+'-'+ds+'-*')):
        if not (p/'score.json').is_file():
            continue
        score,m = [json.loads((p/(k+'.json')).read_bytes()) for k in ['score','metrics']]
        db = sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
        rows = {Path(k).stem:(n,h,s,b) for k,n,h,s,b in db.execute('select path,sample_count,phashes,scale,blob from files join learned_embeddings on file_id=id')}
        db.close()
        assert set(rows)==set(meta)
        fp,tp = [{tuple(sorted(z['pair'])) for z in score[k]} for k in ('fp_list','pos_detected_pairs')]
        if not base: base = rows,fp,tp
        ref,f,t = base
        if (fp,tp)!=(f,t):
            print(p.name,'new',fp-f,'removed',f-fp,'lost',t-tp,'gained',tp-t,file=sys.stderr)
        log = (p/'server.out.log').read_text(encoding='utf8')
        assert 'GPU inference check passed' in log
        hw = '-h-' in p.name
        assert hw == ('hardware decode device init=d3d11va=hw:0' in log)
        threads = 4 if '-4-' in p.name else 2
        assert 'split_decode_threads: Some('+str(threads)+')' in log
        widths = [int(n) for hist in re.findall(r'batch_hist=(\S+)',log) for n in re.findall(r'(\d+):\d+/',hist)]
        assert max(widths)==(16 if prefix=='stdfeed' else 2)
        stats = collections.Counter()
        for l in log.splitlines():
            if 'ffmpeg_read_wait_ms=' in l:
                vals = dict(re.findall(r'(\w+)=([\d.]+)',l))
                stats.update({k:float(vals[k]) for k in fields})
                stats[meta[ids[int(vals['size_bytes'])]]['codec_name']] += float(vals['ffmpeg_read_wait_ms'])
                stats['count']+=1
            if 'decode fallbacks since the last match pass' in l:
                stats.update({k:int(v) for k,v in re.findall(r'(\w+)=(\d+)',l)})
        assert stats['count']==30
        w.writerow([p.name,round(m['elapsed_to_idle_seconds'],3),round(m['job_peak_committed_bytes']/2**20),len(fp),len(tp),len(fp-f),len(t-tp),sum(rows[k][:2]!=ref[k][:2] for k in rows),sum(rows[k][2:]!=ref[k][2:] for k in rows),*[round(stats[k],2) for k in fields+fb+['hevc','av1','h264']]])
