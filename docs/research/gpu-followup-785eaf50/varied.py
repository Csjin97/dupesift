"""Synthetic gpu-synth-02. Requires numpy, FFmpeg, ffprobe and NVENC."""
import json,subprocess as sp,itertools,hashlib
from pathlib import Path
import numpy as np
dest=Path('data/eval/real/gpu-synth-02')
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
  rng=np.random.default_rng(52000+i)
  args=['ffmpeg','-v','error','-nostdin','-f','rawvideo','-pix_fmt','rgb24','-s','320x180','-r','12','-i','-','-filter_threads','2','-vf',f'scale={w}:{h}:flags=bilinear,format='+('p010le' if depth==10 else 'nv12'),'-c:v',codec+'_nvenc','-preset','p2','-b:v','4M',str(fil)]
  with sp.Popen(args,stdin=sp.PIPE) as proc:
   for second in range(n):
    if not i%4==0 or second%5==0:
     from PIL import Image,ImageDraw
     bg=tuple(map(int,rng.integers(0,180,3)))
     canvas=Image.new('RGB',(320,180),bg)
     draw=ImageDraw.Draw(canvas)
     def color():return tuple(map(int,rng.integers(0,256,3)))
     def xy():return (int(rng.integers(-10,320)),int(rng.integers(-10,180)))
     for j in range([5,35,7,20,12,80,3,16,4,13,8,6,20,28,10][i]):
      u,v=xy()
      box=(u,v,u+int(rng.integers(25,150)),v+int(rng.integers(25,100)))
      if i in (0,5,10):draw.ellipse(box,fill=color(),outline=color(),width=i+1)
      elif i in (1,6,11):draw.line([xy(),xy(),xy()],color(),width=i+2)
      elif i in (2,7,12):draw.polygon([xy() for _ in range(i+2)],fill=color())
      elif i in (3,8,13):draw.rectangle(box,fill=color(),outline=color(),width=i)
      else:draw.arc(box,0,270,color(),width=i)
     if i%2:draw.text((35,55),f'{i:02} / {second:02}',fill=color(),font_size=46)
     img=np.asarray(canvas)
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
