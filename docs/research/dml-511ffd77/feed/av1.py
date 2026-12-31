"""Check RGB sampling with and without FFmpeg skip_frame on both AV1 paths."""
from pathlib import Path
import subprocess,sys,csv
from itertools import combinations
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow('key,a,b,frames_a,frames_b,different,common_hashes'.split(','))
for key in ['orig03','orig09','orig04']:
    f=next((Path(sys.argv[2])/'gpu-synth-01'/'videos').glob(key+'.*'))
    hashes={}
    for hw in (False,True):
        for skip in (False,True):
            args=[sys.argv[1],'-hide_banner','-nostdin','-v','verbose']
            if skip:args+=['-skip_frame','noref']
            if hw:args+=['-hwaccel','d3d11va','-hwaccel_device','0']
            args+=['-threads:v','2','-i',str(f),'-filter_threads','1','-vf','setpts=PTS-STARTPTS,fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=256:256,format=rgb24','-threads:v','1','-f','framehash','-']
            proc=subprocess.run(args,capture_output=True)
            assert proc.returncode==0
            if hw: assert b'd3d11' in proc.stderr.lower()
            idx=('d3d' if hw else 'cpu')+('_skip' if skip else '_all')
            hashes[idx]=[l.split(',')[-1].strip() for l in proc.stdout.decode().splitlines() if not l.startswith('#')]
    for a,b in combinations(hashes,2):
        x,y=hashes[a],hashes[b]
        w.writerow([key,a,b,len(x),len(y),sum(i!=j for i,j in zip(x,y)),len(set(x)&set(y))])
