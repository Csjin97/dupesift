"""Synthetic gpu-synth-01. Requires numpy, FFmpeg, ffprobe and NVENC."""
import json,subprocess as sp,itertools,hashlib
from pathlib import Path
import numpy as np
dest=Path('data/eval/real/gpu-synth-01')
folder=dest/'videos'
folder.mkdir(parents=True,exist_ok=True)
inventory={}
pairs=[]
for i,(h,(codec,depth)) in enumerate(itertools.product([480,1080,2160],[('h264',8),('hevc',8),('hevc',10),('av1',8),('av1',10)])):
 w={480:854,1080:1920,2160:3840}[h]
 n=90 if i in (1,7,13) else 20
 a,b=f'orig{i:02}',f'edit{i:02}'
 pairs.append(dict(query_id=b,reference_id=a))
 fil=folder/(a+'.mp4')
 typ=['partial','inset','mask'][i%3]
 if not fil.exists():
  rng=np.random.default_rng(31000+i)
  args=['ffmpeg','-v','error','-nostdin','-f','rawvideo','-pix_fmt','rgb24','-s','320x180','-r','12','-i','-','-filter_threads','2','-vf',f'scale={w}:{h}:flags=bilinear,format='+('p010le' if depth==10 else 'nv12'),'-c:v',codec+'_nvenc','-preset','p2','-b:v','4M',str(fil)]
  with sp.Popen(args,stdin=sp.PIPE) as proc:
   for second in range(n):
    if not i%4==0 or second%5==0:
     grid=rng.integers(0,256,(9,16,3),dtype=np.uint8)
     img=grid.repeat(20,0).repeat(20,1)
    for frame in range(12):
     pix=img if i%4==0 else np.roll(img,(frame*(i%3+1),frame*(i%5+2)),(0,1))
     proc.stdin.write(pix.tobytes())
   proc.stdin.close()
   assert proc.wait()==0
 g=folder/(b+'.mp4')
 edit=dict(partial='scale=640:360',inset='scale=544:306,pad=640:360:48:26:black',mask='scale=640:360,drawbox=x=60:y=80:w=100:h=90:color=black:t=fill')[typ]
 if not g.exists():
  sp.run(['ffmpeg','-nostdin','-v','error','-threads','2','-i',str(fil),'-filter_threads','1','-ss','4','-t','12','-vf',edit,'-c:v','libx264','-pix_fmt','yuv420p','-threads','2','-preset','veryfast',str(g)],check=True)
 for file in [fil,g]:
  info=json.loads(sp.check_output(['ffprobe','-v','error','-select_streams','v:0','-show_entries','stream=codec_name,pix_fmt,width,height,duration','-of','json',str(file)]))['streams'][0]
  if file==fil:assert info['codec_name']==codec and info['height']==h and ('10' in info['pix_fmt'])==(depth==10)
  inventory[file.stem]=dict(**info,sha256=hashlib.sha256(file.read_bytes()).hexdigest(),kind=typ if file==g else 'source')
 print(i,codec,h,depth,flush=True)
neg=[dict(query_id=a,reference_id=b) for l,r in itertools.combinations(pairs,2) for a,b in itertools.product(l.values(),r.values())]
for name,data in [('inventory',inventory),('ground_truth',dict(positive_pairs=pairs,negative_pairs=neg))]:
 (dest/(name+'.json')).write_text(json.dumps(data,indent=2))
