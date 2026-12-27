"""Run after freeze.py with the four paths in models.sha256 order."""
import sys,csv
from prepare import P,decode,json,hashlib,np,Image,media
import onnxruntime as ort
def digest(path,algo='sha256'):
    with open(path,'rb') as f:return hashlib.file_digest(f,algo).hexdigest()
lock=json.load(open('lock-v2.json'))
s=json.load(open('split-v2.json',encoding='utf8'))
for f,h in (lock|s['files']).items():assert digest(f)==h
for i,v in s['sources'].items():assert digest(media(i),'sha1')==v['sha1']
paths=sys.argv[1:]
assert len(paths)==4
for line,path in zip(P('models.sha256').read_text().splitlines(),paths):assert digest(path)==line.split()[0]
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
print(len(frames),'unique RGB frames',flush=True)
report=dict(split=s['id'],sha256=lock['split-v2.json'],frames=hashlib.sha256(b''.join(frames)).hexdigest())
opts=ort.SessionOptions()
opts.intra_op_num_threads=4
values=list(frames.values())
for name,path,size in zip('PSBA',paths,[256,224,224,256]):
    model=ort.InferenceSession(path,opts,providers=['CPUExecutionProvider'])
    inp=model.get_inputs()[0]
    out=[]
    for j in range(0,len(values),8):
        x=np.array([Image.fromarray(f).resize((size,size),Image.Resampling.BILINEAR) for _,f in values[j:j+8]])
        x=((x/255.-[.485,.456,.406])/[.229,.224,.225]).transpose(0,3,1,2).astype('f')
        out.append(model.run(None,{inp.name:x})[0])
    y=np.concatenate(out).reshape(len(values),512)
    y/=np.linalg.norm(y,axis=1,keepdims=True)
    assert np.isfinite(y).all()
    for precision,z in [('float',y),('int8',np.rint(127*y)/127)]:
        rows={}
        for key,(a,b,gt) in pairs.items():
            h=z[a]@z[b].T>=s['threshold']
            peak=max(int(h.diagonal(d).sum()) for d in range(1-len(a),len(b)))
            rates=[float(h.diagonal(d)[lo:hi].mean()) for lo,hi,d in gt]
            rows[key]=dict(positive=bool(gt),accepted=peak>=s['min_aligned_hits'],peak=peak,hits=int(h.any(1).sum()),rates=rates)
        report.setdefault(precision,{})[name]=dict(sha256=digest(path),rows=rows)
    print(name,'done',flush=True)
with open('results-v2.json','x') as f:json.dump(report,f)
