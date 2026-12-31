"""Server-side differences by file for hardware versus software decode."""
import sqlite3,json,csv,sys,struct
from pathlib import Path
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow('dataset,run,id,codec,format,cpu_n,gpu_n,phash_rows,max_hamming,scale_changed,embedding_rows'.split(','))
def load(p):
    db=sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
    v={Path(f).stem:(n,[i[0] for i in struct.iter_unpack('<Q',h)],s,[b[i:i+d] for i in range(0,len(b),d)]) for f,n,h,s,b,d in db.execute('select path,sample_count,phashes,scale,blob,dims from files join learned_embeddings on id=file_id')}
    db.close()
    return v
for ds in '12':
    meta=json.loads((Path(sys.argv[1])/('gpu-synth-0'+ds)/'inventory.json').read_bytes())
    ref=load(Path('data/eval/feed-'+ds+'-2-a'))
    for p in sorted(Path('data/eval').glob('feed-'+ds+'-h-*')):
        if not (p/'score.json').exists(): continue
        other=load(p)
        for k,(n,h,s,b) in sorted(other.items()):
            if ref[k]==other[k]:continue
            n0,h0,s0,b0=ref[k]
            dist=[(a^c).bit_count() for a,c in zip(h,h0)]
            w.writerow([ds,p.name[-1],k,meta[k]['codec_name'],meta[k]['pix_fmt'],n0,n,sum(bool(d) for d in dist),max(dist,default=0),int(s!=s0),sum(a!=c for a,c in zip(b,b0))])
