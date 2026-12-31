"""Exact per-file comparisons of serialized server embeddings within a corpus."""
from pathlib import Path
import sqlite3, csv, sys
from itertools import combinations
import numpy as np
w = csv.writer(sys.stdout,lineterminator='\n')
w.writerow('set,left,right,files,diff_rows,diff_bytes,max_code_delta,diff_scales,min_cos,affected_ids'.split(','))
for ds in '12':
    data = {}
    for p in sorted(Path('data/eval').glob('reuse-'+ds+'-*')):
        if not (p/'score.json').exists():
            continue
        db = sqlite3.connect((p/'dupesift.db').resolve().as_uri()+'?mode=ro',uri=True)
        data[p.name[-2:]] = {Path(name).stem:(s,np.frombuffer(b,np.int8).reshape(n,d).astype('d')) for name,n,s,b,d in db.execute('select path,sample_count,scale,blob,dims from files join learned_embeddings on id=file_id')}
        db.close()
    for a,b in combinations(data,2):
        rows = size = scale = delta = 0
        affected = []
        cosine = 1.
        for name,(sx,x) in sorted(data[a].items()):
            sy,y = data[b][name]
            if sx==sy and np.array_equal(x,y):
                continue
            affected.append(name)
            scale += sx!=sy
            rows += (x!=y).any(1).sum()
            size += (x!=y).sum()
            delta = max(delta,int(abs(x-y).max()))
            sims = (x*y).sum(1)/(np.linalg.norm(x,axis=1)*np.linalg.norm(y,axis=1))
            assert np.isfinite(sims).all()
            cosine = min(cosine,sims.min())
        w.writerow([ds,a,b,len(affected),rows,size,delta,scale,cosine,' '.join(affected)])
