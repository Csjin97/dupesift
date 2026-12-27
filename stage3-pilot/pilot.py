"""Paired, fixed-budget contrast experiment. Run in the pilot directory."""
from pathlib import Path
import hashlib,json,subprocess,sys,os
os.environ['CUBLAS_WORKSPACE_CONFIG']=':4096:8'
import torch,numpy as np,onnxruntime as ort
from PIL import Image
from common import normalize_rgb
from model import StudentDescriptor
from train import distillation_losses,hard_negative_loss
from torch.nn import functional as F
root=Path(sys.argv[1])
def sha(p):
    with open(p,'rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
assert sha('inputs.json')=='35d600fa815cab523bc490a5025e44323092cefc4e6754e1fca4acb4eeac4478'
c=json.load(open('inputs.json'))
torch.manual_seed(c['seed'])
torch.use_deterministic_algorithms(True)
torch.set_num_threads(3)
opts=ort.SessionOptions()
opts.intra_op_num_threads=3
def session(p):
    return ort.InferenceSession(str(p),opts,providers=['CPUExecutionProvider'])
def run(m,x):
    z=np.concatenate([m.run(None,{m.get_inputs()[0].name:x[j:j+8]})[0] for j in range(0,len(x),8)])
    return F.normalize(torch.from_numpy(z.reshape(len(x),512)),dim=1)
def rgb(p,h):
    assert sha(p)==h
    return np.array(Image.open(p).convert('RGB').resize((256,256),Image.Resampling.BILINEAR))
def batch(frames,size=256):
    return np.stack([normalize_rgb(np.asarray(Image.fromarray(x).resize((size,size),Image.Resampling.BILINEAR))) for x in frames])
def photos(side):
    return [[rgb(r['file'],r['digest']) for r in p['images']] for p in c[side]]
def transform(x,j):
    if j%2:
        b=x.copy()
        b[:,:64+8*(j%5)]=0
    else:
        m=28+8*(j%3)
        b=np.array(Image.fromarray(x[m:-m,m:-m]).resize((256,256),Image.Resampling.BILINEAR))
        b[202:234]=0
    return b
def videos():
    for i,r in c['dev_video'].items():
        with open(i+'.webm','rb') as f:assert hashlib.file_digest(f,'sha1').hexdigest()==r['sha1']
        b=subprocess.check_output(['ffmpeg','-v','error','-threads','2','-i',i+'.webm','-vf','fps=1,scale=256:256','-frames:v','12','-pix_fmt','rgb24','-f','rawvideo','-'])
        yield np.frombuffer(b,np.uint8).reshape(12,256,256,3)
dev=photos('dev')
for frames in videos():
    for j in range(0,12,4):
        dev.extend([[x,transform(x,j//4+2*j)] for x in frames[j:j+4]])
dx=batch([x for pair in dev for x in pair])
def metrics(z):
    sim=(z[::2]*z[1::2]).sum(1)
    n=sim[:4];p=sim[4:].view(5,3,4)
    hits=(p>=.7).sum(2)>=3
    return dict(fp=int((n>=.7).sum()),miss=int((~hits).sum()),neg=float(n.mean()),pos=float(p.mean()),
                hits=hits.tolist(),negatives=n.tolist())
product=root/'models/student-medium-256-ep30.onnx'
assert sha(product)=='ba2f4cc45d90d4dbbb12a8f0bb164899c76413f15b1214123fdaa899ec4bf4a5'
p1=run(session(product),dx)
p2=run(session(product),dx)
assert torch.equal(p1,p2)
initial=root/'runs/full-medium-256-cos-ema/checkpoint-ema.pt'
assert sha(initial)==c['initial']
state=torch.load(initial,map_location='cpu',weights_only=True)['model']
teacher=root/'models/sscd_disc_mixup_teacher.onnx'
assert sha(teacher)=='336ac79e9e5ab23ee572350cb98af3539834e5ed7da6f36eea52c6e18ed2edd1'
def create():
    m=StudentDescriptor('medium',pretrained=False)
    m.load_state_dict(state)
    return m.cuda().eval()
models={n:create() for n in 'CH'}
def assess(m):
    with torch.no_grad():
        return metrics(torch.cat([m(z.cuda()).cpu() for z in torch.from_numpy(dx).split(8)]))
base=assess(models['C'])
assert base==assess(models['H'])
print('dev product repeat max delta',float((p1-p2).abs().max()),'initial',base,flush=True)
train=photos('train')
for records in c['video'].values():
    for j,r in enumerate(records):
        x=rgb(root/'data'/r['path'],r['sha256'])
        train.append([x,transform(x,j)])
allframes=[x for pair in train for x in pair]
x=torch.from_numpy(batch(allframes))
target=run(session(teacher),batch(allframes,320))
assert len(train)==212
if '--check' in sys.argv:
    print('preflight ok',x.shape,target.shape)
    sys.exit()
runpath=Path('paired-01')
runpath.mkdir()
opt={n:torch.optim.AdamW(m.parameters(),lr=c['lr'],weight_decay=.01) for n,m in models.items()}
history=dict(product=metrics(p1),repeat_max_delta=0,initial=base,steps={})
for step in range(1,max(c['steps'])+1):
    # Every five steps each event contributes one pair.
    ids=list(range((step-1)%5,20,5))+[20+((step-1)*12+j)%192 for j in range(12)]
    order=[2*j+k for k in (0,1) for j in ids]
    xb=x[order].cuda()
    yb=target[order].cuda()
    for name,m in models.items():
        opt[name].zero_grad(set_to_none=True)
        out=m(xb)
        loss,_=distillation_losses(out,yb,temporal_valid=torch.zeros(16,dtype=torch.bool,device='cuda'),
            temporal_start=16,cosine_weight=1.,mse_weight=.1,relational_weight=.5,temporal_weight=0.,memory_bank=None)
        if name=='H':
            neg,_,_=hard_negative_loss(out[:4],out[16:20],yb[16:20],torch.ones(4,dtype=torch.bool,device='cuda'),margin=c['negative_margin'])
            pos=F.relu(c['positive_margin']-(out[4:16]*out[20:]).sum(1)).mean()
            loss=loss+c['weight']*(neg+pos)
        loss.backward()
        torch.nn.utils.clip_grad_norm_(m.parameters(),1.,error_if_nonfinite=True)
        opt[name].step()
    if step in c['steps']:
        stats={n:assess(m) for n,m in models.items()}
        history['steps'][step]=stats
        for n,m in models.items():torch.save(m.state_dict(),runpath/f'{n}-{step}.pt')
        print(step,stats,flush=True)
        if stats['H']['fp']>base['fp'] or stats['H']['miss']>base['miss']:break
def rank(t):
    r=history['steps'][t]['H']
    return r['fp'],r['miss'],r['neg']-r['pos'],t
best=min(history['steps'],key=rank)
history['selected']=best
(runpath/'dev.json').write_text(json.dumps(history,indent=2))
for n,m in models.items():
    m.cpu().load_state_dict(torch.load(runpath/f'{n}-{best}.pt',map_location='cpu',weights_only=True))
    path=runpath/f'{n}.onnx'
    torch.onnx.export(m,torch.zeros(1,3,256,256),str(path),opset_version=20,dynamo=False,
        input_names=['image'],output_names=['descriptor'],dynamic_axes={'image':{0:'batch'},'descriptor':{0:'batch'}})
    z=run(session(path),dx)
    with torch.no_grad():ref=torch.cat([m(b) for b in torch.from_numpy(dx).split(8)])
    assert (z-ref).abs().max()<1e-4
    print(n,best,sha(path),flush=True)
assert sha(initial)==c['initial']
