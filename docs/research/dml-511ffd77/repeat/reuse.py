"""Replay the split filter and model-input reuse decisions on stopped eval DBs."""
import csv, hashlib, json, re, sqlite3, struct, subprocess, sys
from pathlib import Path
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow('set,id,codec,frames,reused,copy_different_rgb,inferred,within_file,across_only,gray_repeats'.split(','))
reset='setparams=color_primaries=unknown:color_trc=unknown'
graph=("[0:V:0]setpts=PTS-STARTPTS,split=2[grayin][rgbin];"
       "[grayin]select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',"
       +reset+",format=gray[grayout];[rgbin]fps=1,"+reset+",scale=256:256[rgbout]")
for ds in '12':
    src=Path(sys.argv[2])/('gpu-synth-0'+ds)
    meta=json.loads((src/'inventory.json').read_bytes())
    p=Path('data/eval')/('budget-'+ds+'a1')
    db=sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
    values={Path(f).stem:(n,r,[i[0] for i in struct.iter_unpack('<Q',h)]) for f,n,r,h in db.execute('select path,sample_count,reused,phashes from learned_embeddings join files on id=file_id')}
    db.close()
    assert len(values)==30
    corpus=set()
    for key,(n,reused,ph) in sorted(values.items()):
        f=next((src/'videos').glob(key+'.*'))
        assert hashlib.sha256(f.read_bytes()).hexdigest()==meta[key]['sha256']
        args=[sys.argv[1],'-v','error','-nostdin','-skip_frame','noref','-threads:v','2','-i',str(f),
              '-filter_complex',graph,'-filter_complex_threads','1','-filter_threads','1',
              '-map','[grayout]','-map','[rgbout]','-an','-sn','-dn','-c:v:0','rawvideo',
              '-pix_fmt:v:0','gray','-fps_mode:v:0','passthrough','-c:v:1','rawvideo',
              '-pix_fmt:v:1','rgb24','-threads:v','1','-f','framehash','-hash','sha256','pipe:1']
        result=subprocess.run(args,capture_output=True)
        assert result.returncode==0,key
        gray,rgb=[],[]
        for line in result.stdout.decode().splitlines():
            if line.startswith('#'): continue
            cols=line.split(',')
            (gray,rgb)[int(cols[0])].append(cols[-1].strip())
        assert len(rgb)==len(ph)==n and len(gray)>0,key
        last=None
        last_infer=None
        copied=different=within=across=0
        local=set()
        for i,(h,x) in enumerate(zip(ph,rgb)):
            if i>=2 and h and h==ph[i-1]==ph[i-2]:
                reuse=last==x
                last=x
            else:
                last=None
                reuse=i>0 and ph[i-1]==h
            if reuse:
                copied+=1
                different+=x!=last_infer
                continue
            last_infer=x
            if x in local:within+=1
            elif x in corpus:across+=1
            local.add(x)
        assert copied==reused,(key,copied,reused)
        corpus.update(local)
        w.writerow([ds,key,meta[key]['codec_name'],n,copied,different,n-copied,within,across,len(gray)-len(set(gray))])
        sys.stdout.flush()
