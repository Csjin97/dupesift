"""One paired run on the locked v2 input. Launch from validation-20261227."""
import sys,hashlib,json
from pathlib import Path
import numpy as np
from PIL import Image
import onnxruntime as ort
sys.path.insert(0,str(Path.cwd()))
from prepare import decode,media
out=Path('../stage3-pilot/paired-01')
def digest(path,algo='sha256'):
    with open(path,'rb') as f:return hashlib.file_digest(f,algo).hexdigest()
assert json.load(open(out/'dev.json'))['selected']==20
paths={'C':'b423268c0409a191d8ac663a85d44495780072588611e3fb2549d295314eaa09',
       'H':'be5956821b4d873f360b41829dbec865033c3659be4664421afde8a6e567f922'}
for name,h in paths.items():assert digest(out/(name+'.onnx'))==h
s=json.load(open('split-v2.json',encoding='utf8'))
base=json.load(open('results-v2.json'))
assert digest('split-v2.json')==base['sha256']=='d8a59194c36e2586469c243d5b6c8a016e800f5b0552253e3804bf6b45f7b45d'
for f,h in s['files'].items():assert digest(f)==h
for i,v in s['sources'].items():assert digest(media(i),'sha1')==v['sha1']
frames={}
def ids(x):
    result=[]
    for a in x:
        h=hashlib.sha256(a.tobytes()).digest()
        if h not in frames:frames[h]=(len(frames),a.copy())
        result.append(frames[h][0])
    return result
pairs={}
for k,r in s['pairs'].items():
    i,t,u,c=r['source'],r['a'],r['b'],r['kind']
    gt=[]
    if c in ('podium','edit'):
        def clip(start):
            if r.get('legacy'):return decode(i,start,6)
            if c=='podium':
                origin=max(x for x in (1275,1395,3339) if x<=start)
                return decode(i,origin,60)[start-origin:start-origin+6]
            return decode(i,0,2000)[start:start+6]
        a,b=clip(t),clip(u)
        assert len(a)==len(b)==6
    else:
        a=decode(i,t,12) if r.get('legacy') else decode(i)[t:t+12]
        assert len(a)==12
        b=a.copy()
        if c=='partial':
            n,d,m=r['length'],r['offset'],r['crop']
            b=decode(r['context'])[:12].copy()
            for j,p in enumerate(a[d:d+n]):
                b[j+2]=np.asarray(Image.fromarray(p[m:-m,m:-m]).resize((256,256),Image.Resampling.BILINEAR))
            b[2:2+n,202:234]=0
            gt=[(d,d+n,2-d)]
        elif c=='mask':
            b[:,:,:r.get('width',64)]=0
            gt=[(0,12,0)]
        else:
            if 'band' in r:b[:,240-r['band']:240]=0
            b=np.concatenate([b[:6],np.zeros_like(b[:2]),b[6:]])
            gt=[(0,6,0),(6,12,2)]
    pairs[k]=(ids(a),ids(b),gt)
assert len(pairs)==800 and len(frames)==6119
assert hashlib.sha256(b''.join(frames)).hexdigest()==base['frames']
report=dict(split=s['id'],frames=base['frames'],sha256=base['sha256'])
opts=ort.SessionOptions()
opts.intra_op_num_threads=4
values=list(frames.values())
models={name:ort.InferenceSession(str(out/(name+'.onnx')),opts,providers=['CPUExecutionProvider']) for name in paths}
features={name:[] for name in models}
with (out/'iv-start.json').open('x') as f:json.dump(dict(report,models=paths),f)
for j in range(0,len(values),8):
    x=np.array([f for _,f in values[j:j+8]])
    x=((x/255.-[.485,.456,.406])/[.229,.224,.225]).transpose(0,3,1,2).astype('f')
    for name,m in models.items():
        features[name].append(m.run(None,{m.get_inputs()[0].name:x})[0])
    if j%1024==0:print(j,flush=True)
for name,parts in features.items():
    y=np.concatenate(parts).reshape(len(values),512)
    y/=np.linalg.norm(y,axis=1,keepdims=True)
    assert np.isfinite(y).all()
    for precision,z in [('float',y),('int8',np.rint(127*y)/127)]:
        rows={}
        for key,(a,b,gt) in pairs.items():
            h=z[a]@z[b].T>=s['threshold']
            peak=max(int(h.diagonal(d).sum()) for d in range(1-len(a),len(b)))
            rates=[float(h.diagonal(d)[lo:hi].mean()) for lo,hi,d in gt]
            rows[key]=dict(positive=bool(gt),accepted=peak>=s['min_aligned_hits'],peak=peak,hits=int(h.any(1).sum()),rates=rates)
        report.setdefault(precision,{})[name]=dict(sha256=paths[name],rows=rows)
with (out/'iv-results.json').open('x') as f:json.dump(report,f)
