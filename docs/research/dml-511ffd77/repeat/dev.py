"""Count exact RGB repeats without reusing the augmented pair frame bank."""
import csv,sys,json,hashlib
from pathlib import Path
root=Path(sys.argv[1])
meta=json.loads((root/'dev-v2.json').read_bytes())
assert meta['id']=='dev-20261227-speaker-02' and meta['fps']==1
w=csv.writer(sys.stdout,lineterminator='\n')
w.writerow(['source_index','frames','adjacent','other_local','other_source'])
seen=set()
size=256*256*3
for idx,(_,s) in enumerate(sorted(meta['sources'].items()),1):
    p=(root/s['local_rgb']).resolve()
    assert p.is_relative_to(root.resolve())
    buf=p.read_bytes()
    assert hashlib.sha256(buf).hexdigest()==s['rgb_sha256'] and len(buf)==size*s['seconds']
    local=set()
    prev=None
    adjacent=other=cross=0
    for i in range(0,len(buf),size):
        h=hashlib.sha256(buf[i:i+size]).digest()
        if h==prev:adjacent+=1
        elif h in local:other+=1
        elif h in seen:cross+=1
        prev=h
        local.add(h)
    seen.update(local)
    w.writerow([idx,len(buf)//size,adjacent,other,cross])
