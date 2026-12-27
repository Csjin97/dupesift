"""Compare selected dev decisions after CPU ONNX export without running any training."""
import json,sys,hashlib
from pathlib import Path
import numpy as np
import torch,onnxruntime as ort
from model import StudentDescriptor
d=Path('paired-02')
dev=json.load(open('dev-v2.json',encoding='utf8'))
x=np.load('dev-v2.npy',mmap_mode='r')
step=json.load(open(d/'dev.json'))['selected']
orig=json.load(open(d/f'step-{step}.json'))
p=json.load(open(d/'P.json'))
opts=ort.SessionOptions()
opts.intra_op_num_threads=4
torch.set_num_threads(3)
result={}
for name in 'HC':
    m=StudentDescriptor('medium',pretrained=False)
    m.load_state_dict(torch.load(d/f'{name}-{step}.pt',weights_only=True,map_location='cpu'))
    m.eval()
    path=d/f'{name}.onnx'
    torch.onnx.export(m,torch.zeros(1,3,256,256),str(path),opset_version=20,dynamo=False,input_names=['image'],output_names=['descriptor'],dynamic_axes={'image':{0:'batch'},'descriptor':{0:'batch'}})
    session=ort.InferenceSession(str(path),opts,providers=['CPUExecutionProvider'])
    parts=[]
    for j in range(0,len(x),8):
        batch=((x[j:j+8]/255.-[.485,.456,.406])/[.229,.224,.225]).transpose(0,3,1,2).astype('f')
        parts.append(session.run(None,{'image':batch})[0])
    y=np.concatenate(parts).reshape(len(x),512)
    y/=np.linalg.norm(y,axis=1,keepdims=True)
    assert np.isfinite(y).all()
    result[name]={'sha256':hashlib.sha256(path.read_bytes()).hexdigest()}
    for prec,z in [('float',y),('int8',np.rint(y*127)/127)]:
        r={'fp':[],'tp':[]}
        for row in dev['pairs']:
            h=z[row['frames_a']]@z[row['frames_b']].T>=.70
            if any(h.diagonal(k).sum()>=3 for k in range(1-len(h),len(h))):
                r['fp' if row['kind']=='fixed' else 'tp'].append(row['id'])
        changes=sum(len(set(r[k])^set(orig[name][prec][k])) for k in r)
        result[name][prec]=dict(**r,changes=changes)
        print(name,prec,len(r['fp']),len(r['tp']),len(set(p[prec]['tp'])-set(r['tp'])),changes,flush=True)
with open(d/'cpu.json','x') as f:json.dump(result,f)
