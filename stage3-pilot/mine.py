from pathlib import Path
import itertools
import numpy as np
import onnxruntime as ort
from PIL import Image
import sys
opts=ort.SessionOptions()
opts.intra_op_num_threads=3
m=ort.InferenceSession(sys.argv[1],opts,providers=['CPUExecutionProvider'])
cache=dict(np.load('embed.npz')) if Path('embed.npz').exists() else {}
for p in sorted(Path('pics').glob('*.jpg')):
    if p.stem in cache:continue
    x=np.array(Image.open(p).convert('RGB').resize((256,256),Image.Resampling.BILINEAR))
    x=((x/255.-[.485,.456,.406])/[.229,.224,.225]).transpose(2,0,1).astype('f')
    a=m.run(None,{m.get_inputs()[0].name:x[None]})[0].reshape(-1)
    cache[p.stem]=a/np.linalg.norm(a)
np.savez('embed.npz',**cache)
for n in sorted(set(k.split('-')[0] for k in cache),key=int):
    group=[k for k in cache if k.startswith(n+'-')]
    pairs=sorted([(round(float(cache[a]@cache[b]),2),a.split('-')[1],b.split('-')[1]) for a,b in itertools.combinations(group,2)],reverse=True)
    print(n,*['%s/%s=%.2f'%(a,b,c) for c,a,b in pairs[:3]])
