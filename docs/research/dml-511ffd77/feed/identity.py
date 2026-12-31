"""Exact fingerprint and embedding comparisons. Compare to the first software run within each build."""
import sqlite3, csv, sys
from pathlib import Path
def read(p):
    db=sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
    values={Path(f).stem:(a,b,c,h,s,x) for f,a,b,c,h,s,x in db.execute(
        'select path,tier1_global,tier2_temporal,partial_temporal,phashes,scale,blob '
        'from files join fingerprints as fp on fp.file_id=files.id '
        'join learned_embeddings as le on le.file_id=files.id')}
    db.close()
    assert len(values)==30 and all(r[0] and r[1] for r in values.values())
    return values
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow(['run','global','temporal','partial','learned_phash','scale','vector_files','different_bytes','max_code_delta','vector_ids'])
for prefix in ['feed','stdfeed']:
    for ds in '12':
        ref=None
        for p in sorted(Path('data/eval').glob(prefix+'-'+ds+'-*')):
            if not (p/'score.json').exists():continue
            data=read(p)
            if ref is None:ref=data
            counts=[sum(ref[k][i]!=data[k][i] for k in data) for i in range(6)]
            diff=[]
            names=[]
            for k,row in sorted(data.items()):
                x,y=ref[k][-1],row[-1]
                assert len(x)==len(y)
                if x==y:continue
                names.append(k)
                diff.extend(abs((a^128)-(b^128)) for a,b in zip(x,y) if a!=b)
            w.writerow([p.name,*counts,len(diff),max(diff,default=0),' '.join(names)])
