"""Build or verify the locked frame bank from public sources, without model inference."""
import hashlib,json,subprocess,sys,time,urllib.request
from pathlib import Path
import numpy as np
from PIL import Image
P=Path
def sha(b):return hashlib.sha256(b).hexdigest()
def load_frames(r,fetch=False):
    if not fetch:
        raw=P(r['local_rgb']).read_bytes()
    else:
        size=r['prefix']
        headers={'User-Agent':'DupeSift/1.0 (https://github.com/Csjin97/dupesift; validation)'}
        if size:headers['Range']=f'bytes=0-{size-1}'
        time.sleep(7)
        with urllib.request.urlopen(urllib.request.Request(r['url'],headers=headers),timeout=60) as f:
            b=f.read(size or -1)
        if size:assert sha(b)==r['prefix_sha256']
        else:assert hashlib.sha1(b).hexdigest()==r['sha1']
        raw=subprocess.run(['ffmpeg','-v','quiet','-threads','2','-i','-', '-vf','fps=1,scale=256:256','-frames:v',str(54 if size else 60),'-pix_fmt','rgb24','-f','rawvideo','-'],input=b,stdout=subprocess.PIPE).stdout
    assert sha(raw)==r['rgb_sha256'],r['title']
    return np.frombuffer(raw,np.uint8).reshape(-1,256,256,3)
def pair(bank,r):
    t,u,n=r['a'],r['b'],r['seconds']
    a=bank[r['source_a']][t:t+n]
    b=bank[r['source_b']][u:u+n].copy()
    assert len(a)==len(b)==n
    if r['kind']=='partial':
        d,e,z=r['gt']
        m=r['crop']
        for j,x in enumerate(a[d:e]):
            b[z+j]=np.asarray(Image.fromarray(x[m:-m,m:-m]).resize((256,256),Image.Resampling.BILINEAR))
        b[z:z+e-d,202:234]=0
    elif r['kind']=='mask':
        b[:,:,:r['width']]=0
    else:
        assert r['kind']=='fixed' and r['source_a']!=r['source_b']
        assert not {sha(x.tobytes()) for x in a}&{sha(y.tobytes()) for y in b}
    return a,b
def pack(s,fetch=False):
    bank={k:load_frames(v,fetch) for k,v in s['sources'].items()}
    frames={}
    def ids(seq):
        idx=[]
        for x in seq:
            h=sha(x.tobytes())
            if h not in frames:frames[h]=(len(frames),x)
            idx.append(frames[h][0])
        return idx
    for r in s['pairs']:
        a,b=pair(bank,r)
        for key,clip in [('frames_a',a),('frames_b',b)]:
            values=ids(clip)
            if key in r:assert values==r[key]
            r[key]=values
    h=sha(''.join(frames).encode())
    if 'frame_bank_sha256' in s:assert s['frame_bank_sha256']==h
    s['frame_bank_sha256']=h
    return np.stack([x for _,x in frames.values()])
if __name__=='__main__':
    path=P('dev-v2.json')
    assert sha(path.read_bytes())==P('dev-v2.sha256').read_text().split()[0]
    s=json.loads(path.read_text(encoding='utf8'))
    x=pack(s,'--fetch' in sys.argv)
    print(s['id'],len(s['pairs']),x.shape)
    if '--save' in sys.argv:np.save('dev-v2.npy',x)
