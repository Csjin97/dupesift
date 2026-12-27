"""Run from validation-20261227. Cache decode only, never score during selection."""
import json, subprocess, pathlib, hashlib
import numpy as np
from PIL import Image
P=pathlib.Path
cache=P('../test-results/_tmp/iv2-rgb')
cache.mkdir(parents=True,exist_ok=True)
def media(i):
    return i+'.webm' if P(i+'.webm').exists() else i+'.ogv'
def decode(i,t=0,n=60):
    path=cache/f'{i}-{t}-{n}.rgb'
    if not path.exists():
        with path.open('xb') as out:
            subprocess.run(['ffmpeg','-v','error','-threads','3','-ss',str(t),'-i',media(i),'-vf','fps=1,scale=256:256','-frames:v',str(n),'-pix_fmt','rgb24','-f','rawvideo','-'],stdout=out,check=True)
    return np.memmap(path,mode='r',dtype=np.uint8).reshape(-1,256,256,3)
def preview(a,path,cols):
    b=a[:,::4,::4]
    out=Image.new('RGB',(64*cols,48*((len(b)+cols-1)//cols)))
    for j,x in enumerate(b):
        out.paste(Image.fromarray(x).resize((64,48)),(64*(j%cols),48*(j//cols)))
    out.save(path+'.jpg',quality=90)
def cuts(i):
    a=decode(i,0,2000)
    z=a[:,::4,::4].mean(-1).reshape(len(a),-1).astype('f')
    z-=z.mean(1,keepdims=True)
    z/=np.linalg.norm(z,axis=1,keepdims=True).clip(1)
    candidates=[]
    for t in range(12,len(z)-12):
        score=(z[t-6:t]@z[t:t+6].T).max()
        if score<.62 and (z[t-6:t+6].std(1)>.01).all():
            candidates.append((score,t))
    chosen=[]
    for _,t in sorted(candidates):
        if all(abs(t-x)>=6 for x in chosen):chosen.append(t)
    return sorted(chosen)
if __name__=='__main__':
    for t in (1275,1395,3339):
        preview(decode('194067815',t,60),'podium'+str(t),10)
    for i in json.load(open('cleared-films.json')):
        if P(media(i)).exists():
            print(i,len(cuts(i)),flush=True)
    for i in json.load(open('v2-input.json')):
        if P(i+'.webm').exists():
            print(i,len(decode(i)),flush=True)
