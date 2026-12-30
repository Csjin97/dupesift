import time,json
import torch,numpy as np
def test(x,y,execute,out):
 torch.set_num_threads(2)
 bank=np.load('stage3-pilot/dev-v2.npy',mmap_mode='r')
 m=torch.tensor([.485,.456,.406],dtype=torch.float32)
 s=torch.tensor([.229,.224,.225],dtype=torch.float32)
 mg=m.cuda()[:,None,None]
 sg=s.cuda()[:,None,None]
 rgb=torch.empty((16,256,256,3),dtype=torch.uint8,device='cuda')
 staging=torch.empty_like(rgb,device='cpu',pin_memory=True)
 dst=torch.empty_like(y,device='cpu',pin_memory=True)
 def call(z,mode):
  if mode=='cpu':
   a=torch.from_numpy(z).float().div_(255).sub_(m).div_(s).permute(0,3,1,2).contiguous()
   x.copy_(a)
  else:
   a=torch.from_numpy(z)
   if mode=='pinned':
    staging.copy_(a)
    a=staging
   rgb.copy_(a,non_blocking=True)
   x.copy_(rgb.permute(0,3,1,2))
   x.div_(255).sub_(mg).div_(sg)
  execute()
  dst.copy_(y)
  return dst.numpy().copy()
 items=[bank[i:i+16].copy() for i in range(0,len(bank)-15,16)]
 items.append(bank[-16:].copy())
 for mode in ['cpu','gpu','pinned','pinned','gpu','cpu']:
  for a in items[:8]:call(a,mode)
  start=time.perf_counter()
  data=[call(a,mode) for a in items]
  sec=time.perf_counter()-start
  v=np.concatenate(data[:-1]+[data[-1][-14:]]).astype('d')
  if 'ref' not in locals():ref=v
  cos=(v*ref).sum(1)/(np.linalg.norm(v,axis=1)*np.linalg.norm(ref,axis=1))
  r=dict(mode=mode,sec=sec,fps=len(v)/sec,minimum=float(cos.min()),maxdiff=float(abs(ref-v).max()))
  assert len(v)==len(bank) and np.isfinite(cos).all()
  print(r,flush=True)
  with (out/'copy.jsonl').open('a') as f:print(json.dumps(r),file=f)
