"""Summarize the four product runs, including CPU cycle observations."""
from pathlib import Path
import csv,json,re,sys
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow('run,idle_s,ffmpeg_calls,mux_count,split_count,audio_attempt_count,no_audio_log_count,ffmpeg_cycles,audio_cycles,frames,inferred,reused,split_wall_ms,fingerprint_wall_ms,probe_permit_finish_ms,unattributed_ms,gray_callback_ms,fp,tp,new_fp,lost_tp,audio_lifetime_ms,video_lifetime_ms'.split(','))
for ds in '12':
    def pairs(path):
        score=json.loads((path/'score.json').read_bytes())
        return [{tuple(sorted(r['pair'])) for r in score[f]} for f in ['fp_list','pos_detected_pairs']]
    f0,t0=pairs(Path('data/eval')/f'budget-{ds}a1')
    for i in '123':
        p=Path('data/eval')/f'roles-{ds}a{i}'
        f,t=pairs(p)
        assert (f,t)==(f0,t0)
        stats=json.loads((Path(sys.argv[1])/(p.name+'.json')).read_bytes())
        m=json.loads((p/'metrics.json').read_bytes())
        log=(p/'server.out.log').read_text(encoding='utf8')
        assert 'GPU inference check passed' in log and m['worker_limit']==8 and m['throttle_mode']=='full'
        rgb=[l for l in log.splitlines() if 'split-noref pipeline profile' in l]
        finger=[l for l in log.splitlines() if 'split-noref fingerprint pipeline profile' in l]
        assert len(rgb)==len(finger)==30
        def total(key,lines=rgb):
            return sum(float(re.search(r'\b'+key+r'=([\d.]+)',l)[1]) for l in lines)
        wall=total('wall_ms')
        full=total('total_ms',finger)
        extra=sum(total(k,finger) for k in ['probe_ms','permit_wait_ms','finish_ms'])
        counts=sum(v[0] for v in stats.values())
        mux=stats['-nostdin -hide_banner -muxers'][0]
        audio=stats.get('split_audio',['',''])
        assert counts==61 and mux==1
        w.writerow([p.name,round(m['elapsed_to_idle_seconds'],3),counts,mux,counts-mux,audio[0],
            log.count('merged audio found no audio stream') if i!='1' else '',sum(v[1] for v in stats.values()),audio[1],
            *[int(total(k)) for k in ['emitted_rgb','inferred_frames','reused_frames']],
            *[round(x,2) for x in [wall,full,extra,full-wall-extra,total('gray_callback_ms')]],
            len(f),len(t),len(f-f0),len(t0-t),*[round(stats[k][2]/10000,3) if i=='3' else '' for k in ('split_audio','split_video')]])
