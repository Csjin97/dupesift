"""Paired product distillation with hard negatives and positive similarity floors."""
import os
os.environ['CUBLAS_WORKSPACE_CONFIG']=':4096:8'
from pathlib import Path
import hashlib,json,sys,re
import numpy as np
from PIL import Image
import torch
import torch.nn.functional as F
import onnxruntime as ort
from model import StudentDescriptor
from train import distillation_losses, hard_negative_loss

def sha(path):
    with open(path,'rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()

def tensor(frames):
    return ((np.asarray(frames)/255.-[.485,.456,.406])/[.229,.224,.225]).transpose(0,3,1,2).astype('f')

def read(path,digest):
    assert sha(path)==digest
    return np.array(Image.open(path).convert('RGB').resize((256,256),Image.Resampling.BILINEAR))

def infer(path,x):
    opts=ort.SessionOptions()
    opts.intra_op_num_threads=4
    session=ort.InferenceSession(str(path),opts,providers=['CPUExecutionProvider'])
    rows=[session.run(None,{session.get_inputs()[0].name:tensor(x[i:i+8])})[0] for i in range(0,len(x),8)]
    y=np.concatenate(rows).reshape(len(x),512)
    return y/np.linalg.norm(y,axis=1,keepdims=True)

def judge(y):
    assert np.isfinite(y).all()
    results={}
    for prec,z in [('float',y),('int8',np.rint(y*127)/127)]:
        fp,tp=[],[]
        for p in dev['pairs']:
            h=z[p['frames_a']]@z[p['frames_b']].T>=.70
            n=len(h)
            if max(h.diagonal(d).sum() for d in range(1-n,n))>=3:
                (fp if p['kind']=='fixed' else tp).append(p['id'])
        results[prec]=dict(fp=fp,tp=tp)
    return results

def summarize(result):
    stats={}
    for prec,r in result.items():
        p=product[prec]
        lost=sorted(set(p['tp'])-set(r['tp']))
        stats[prec]=dict(fp=len(r['fp']),tp=len(r['tp']),new=len(set(r['fp'])-set(p['fp'])),
            lost=len(lost),mask=sum(k.startswith('mask-') for k in lost),partial=sum(k.startswith('partial-') for k in lost))
    return stats

@torch.no_grad()
def assess(m):
    y=torch.cat([m(torch.from_numpy(tensor(x[i:i+16])).cuda()).cpu() for i in range(0,len(x),16)]).numpy()
    return judge(y/np.linalg.norm(y,axis=1,keepdims=True))

def rank(r):
    v=list(summarize(r).values())
    return (max(t['lost'] for t in v),sum(t['lost'] for t in v),sum(t['fp'] for t in v))

def save(name,value):
    with (folder/name).open('x') as f:json.dump(value,f,indent=1)

def norm(s):return re.sub(r'[\W_]+','',s.casefold())
def keys(s):
    return {norm(a) for i,r in s['sources'].items() for a in [i,r['sha1'],r['group'],r['title'],r.get('user','')]}-{''}

root=Path(sys.argv[1])
initial=root/'runs/full-medium-256-cos-ema/checkpoint-ema.pt'
teacher=root/'models/student-medium-256-ep30.onnx'
assert sha('inputs.json')=='35d600fa815cab523bc490a5025e44323092cefc4e6754e1fca4acb4eeac4478'
assert sha('dev-v2.json')=='621458f7675ef94cf7b2163615f2aeec70e4be9603c6cd3633f2ebe8dd7f5baf'
c=json.load(open('inputs.json'))
assert sha(initial)==c['initial']
assert sha(teacher)=='ba2f4cc45d90d4dbbb12a8f0bb164899c76413f15b1214123fdaa899ec4bf4a5'
dev=json.load(open('dev-v2.json',encoding='utf8'))
ivfile='../validation-20261227/split-v2.json'
assert sha(ivfile)==c['iv_sha256']
iv=json.load(open(ivfile,encoding='utf8'))
trainkeys={norm(y) for a in c['train'] for p in a['images'] for y in [a['venue'],a['channel'],p['id'],p['author'],p['sha1'],p['user']]}
for i,records in c['video'].items():trainkeys.update(map(norm,[i,records[0]['author'],records[0]['source_title']]))
assert not trainkeys&(keys(dev)|keys(iv)) and not keys(dev)&keys(iv)
assert len({a['channel'] for a in c['train']})==len(c['train'])==20
x=np.load('dev-v2.npy',mmap_mode='r')
assert hashlib.sha256(''.join(hashlib.sha256(t.tobytes()).hexdigest() for t in x).encode()).hexdigest()==dev['frame_bank_sha256']
torch.set_num_threads(3)
torch.manual_seed(c['seed'])
torch.use_deterministic_algorithms(True)
frames=[[read(p['file'],p['digest']) for p in a['images']] for a in c['train']]
for records in c['video'].values():
    for j,r in enumerate(records):
        a=read(root/'data'/r['path'],r['sha256'])
        b=a.copy()
        if j%2:b[:,:64+16*((j//2)%4)]=0
        else:
            margin=28+8*((j//2)%4)
            b=np.array(Image.fromarray(a[margin:-margin,margin:-margin]).resize((256,256),Image.Resampling.BILINEAR))
            b[202:234]=0
        frames.append([a,b])
assert len(frames)==212
folder=Path('paired-02')
folder.mkdir()
settings=dict(dev=dev['id'],seed=c['seed'],input_hash=sha('inputs.json'),initial=sha(initial),teacher=sha(teacher),
              steps=[5,10,15,20],lr=1e-5,margin=.35,negative_weight=.10,positive_weight=.75,
              selection='min worst lost, sum lost, sum FP, steps; no iv if any lost or FP not lower in both')
save('config.json',settings)
flat=np.array(frames).reshape(-1,256,256,3)
target=torch.from_numpy(infer(teacher,flat))
images=torch.from_numpy(tensor(flat))
product=judge(infer(teacher,x))
save('P.json',product)
print('P',summarize(product),flush=True)
state=torch.load(initial,map_location='cpu',weights_only=True)['model']
models={}
for name in 'CH':
    m=StudentDescriptor('medium',pretrained=False)
    m.load_state_dict(state)
    models[name]=m.eval().cuda()
base=assess(models['H'])
save('A.json',base)
print('A',summarize(base),flush=True)
opt={n:torch.optim.AdamW(m.parameters(),lr=settings['lr'],weight_decay=.01) for n,m in models.items()}
history={}
for step in range(1,21):
    ids=list(range((step-1)%5,20,5))+[20+((step-1)*12+j)%192 for j in range(12)]
    order=[2*j+k for k in (0,1) for j in ids]
    xb,yb=images[order].cuda(),target[order].cuda()
    for name,m in models.items():
        opt[name].zero_grad(set_to_none=True)
        z=m(xb)
        loss,_=distillation_losses(z,yb,temporal_valid=torch.zeros(16,dtype=torch.bool,device='cuda'),
            temporal_start=16,cosine_weight=1.,mse_weight=.1,relational_weight=.5,temporal_weight=0.,memory_bank=None)
        if name=='H':
            neg,_,_=hard_negative_loss(z[:4],z[16:20],yb[16:20],torch.ones(4,dtype=torch.bool,device='cuda'),margin=settings['margin'])
            sim=(z[4:16]*z[20:]).sum(1)
            ref=(yb[4:16]*yb[20:]).sum(1)
            # Preserve strong product positives, and support difficult transformed views.
            floor=ref.clamp(.75,.95)
            loss=loss+settings['negative_weight']*neg+settings['positive_weight']*F.relu(floor-sim).mean()
        loss.backward()
        torch.nn.utils.clip_grad_norm_(m.parameters(),1.,error_if_nonfinite=True)
        opt[name].step()
    if step in settings['steps']:
        stats={n:assess(m) for n,m in models.items()}
        history[step]=stats
        save(f'step-{step}.json',stats)
        for n,m in models.items():torch.save(m.state_dict(),folder/f'{n}-{step}.pt')
        print(step,{n:summarize(r) for n,r in stats.items()},flush=True)
        if rank(stats['H'])[:2]>rank(base)[:2]:break
best=min(history,key=lambda t:(rank(history[t]['H']),t))
chosen=history[best]['H']
passed=all(not row['lost'] and row['fp']<len(product[p]['fp']) for p,row in summarize(chosen).items())
save('dev.json',dict(P=summarize(product),A=summarize(base),steps={t:{n:summarize(r) for n,r in rows.items()} for t,rows in history.items()},selected=best,eligible=passed))
print('dev',best,passed,flush=True)
assert sha(initial)==settings['initial']
