"""Sequential warm-cache FFmpeg controls for the three heavy synthetic sources."""
import csv, hashlib, subprocess, sys, time
from pathlib import Path
ff = sys.argv[1]
src = Path(sys.argv[2])
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow(['set','id','trial','mode','wall_ms','out_bytes','nut_sha256'])
reset='setparams=color_primaries=unknown:color_trc=unknown'
graph=("[0:V:0]setpts=PTS-STARTPTS,split=2[grayin][rgbin];"
       "[grayin]select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',"
       +reset+",format=gray[grayout];[rgbin]fps=1,"+reset+",scale=256:256[rgbout]")
out=['-filter_complex',graph,'-filter_complex_threads','1','-filter_threads','1',
     '-map','[grayout]','-map','[rgbout]','-an','-sn','-dn','-c:v:0','rawvideo',
     '-pix_fmt:v:0','gray','-fps_mode:v:0','passthrough','-c:v:1','rawvideo',
     '-pix_fmt:v:1','rgb24','-threads:v','1','-f','nut','pipe:1']
for ds,key in [('2','orig07'),('1','orig12'),('2','orig13')]:
    f = next((src/('gpu-synth-0'+ds)/'videos').glob(key+'.*'))
    f.read_bytes()
    modes = ['copy','decode2','decode4','split2','split4']
    for trial,order in enumerate((modes,modes[::-1]),1):
        for mode in order:
            args=[ff,'-v','error','-nostdin','-hide_banner']
            if mode!='copy':
                args += ['-skip_frame','noref','-threads:v',mode[-1]]
            args += ['-i',str(f)]
            if mode.startswith('split'):
                args += out
            else:
                args += ['-map','0:V:0','-an','-sn','-dn']
                if mode=='copy':
                    args += ['-c:v','copy']
                args += ['-threads:v','1','-f','null','-']
            h=hashlib.sha256()
            size=0
            start=time.perf_counter()
            with subprocess.Popen(args,stdout=subprocess.PIPE) as proc:
                while block:=proc.stdout.read(1024*1024):
                    h.update(block)
                    size+=len(block)
            assert proc.returncode==0
            w.writerow([ds,key,trial,mode,round((time.perf_counter()-start)*1000,2),size,h.hexdigest() if size else ''])
            sys.stdout.flush()
