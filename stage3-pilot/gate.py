"""Freeze pilot inputs before fitting. Run in the pilot directory."""
import csv, hashlib, json, re, subprocess, sys
from pathlib import Path
import numpy as np
from PIL import Image
def sha(p):
    with open(p,'rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
def norm(x):return re.sub(r'[\W_]+','',x.casefold())
def channel(r):
    m=re.search(r'flickr.com/photos/([^/]+)/',r['credit'])
    return norm(m[1] if m else r['author'])
v=Path('../validation-20261227')
iv=json.loads((v/'split-v2.json').read_text(encoding='utf8'))
assert sha(v/'split-v2.json')==json.load(open(v/'lock-v2.json'))['split-v2.json']
tsv=subprocess.check_output(['git','show','5c1c1662:docs/superpowers/plans/2026-12-27-eval-sources.tsv']).decode()
sources=list(csv.DictReader(tsv.splitlines(),delimiter='\t'))
blocked={r['source_id'] for r in sources}
assert len(blocked)==126
channels=json.load(open(v/'channels.json',encoding='utf8'))
assert {r['source_id'] for r in channels}=={r['source_id'] for r in sources if r['platform_or_kind']!='synthetic-source'}
deny=set(map(norm,blocked|set(iv['sources'])|{'The Green Interview','Internet Hall of Fame','VOA','Voice of America','Racconish','SnowyCinema','Flugaal','6D','Tyler de Noche','84user'}))
for r in channels:deny.update(map(norm,[r['channel'].split('/')[-1],r['name']]))
for r in iv['sources'].values():deny.update(map(norm,[r['group'],r['sha1'],r['title']]))
for r in json.load(open(v/'split.json'))['sources'].values():deny.update(map(norm,r[:2]))
deny.discard('')
pool=json.load(open('pool.json'))
cats=list(json.load(open('cats.json')))
selected={"4":[1,5],"6":[0,38],"8":[0,11],"10":[5,7],"11":[3,9],"15":[0,35],"18":[13,16],"20":[26,37],"21":[35,44],"23":[0,9],"27":[18,29],"30":[3,10],"32":[0,10],"36":[26,30],"39":[4,18],"41":[3,9],"43":[9,18],"44":[2,18],"98":[10,21],"339":[11,31],"817":[14,31],"877":[18,35],"879":[9,14],"889":[11,18]}
cache=np.load('embed.npz')
train,dev=[],[]
rows=[]
for n,idx in selected.items():
    a,b=[pool[n][j] for j in idx]
    assert a['author']==b['author'] and channel(a)==channel(b),(n,channel(a),channel(b))
    keys=[f'{n}-{j}' for j in idx]
    side=dev if n in ('98','339','877','879') else train
    pair=dict(venue=cats[int(n)],channel=channel(a),similarity=float(cache[keys[0]]@cache[keys[1]]),images=[])
    for k,r in zip(keys,[a,b]):
        p=Path('pics',k+'.jpg')
        assert r['license'].startswith(('CC BY','CC0'))
        pair['images'].append(dict(r,file=p.as_posix(),digest=sha(p)))
        rows.append((side,r['id'],r['sha1'],r['author'],r['title'],channel(r),sha(p)))
    side.append(pair)
assert len(train)==20 and len(dev)==4
for key in ['venue','channel']:assert len({p[key] for p in train+dev})==24
assert min(p['similarity'] for p in train)>.35
root=Path(sys.argv[1])
ids='165972911 36733763 150118046 194166360 70226978 176224114 110017409 64618126'.split()
videos={i:[] for i in ids}
for r in map(json.loads,open(root/'video-training.jsonl',encoding='utf8')):
    i=r['source_id'].split(':')[-1]
    if i in videos and len(videos[i])<24:
        p=root/r['path']
        assert r['training_inclusion'] and r['commercial_use_allowed'] and sha(p)==r['sha256']
        if not videos[i]:rows.append((train,i,r['source_sha1'],r['author'],r['source_title']))
        videos[i].append({k:r[k] for k in ('path','time_sec','sha256','author','license','source_title')})
assert all(len(v)==24 for v in videos.values())
dv=json.load(open('dev-input.json'))
for i,r in dv.items():
    with open(i+'.webm','rb') as f:assert hashlib.file_digest(f,'sha1').hexdigest()==r['sha1']
    rows.append((dev,i,r['sha1'],r['user'],r['title']))
sets=[set(),set()]
for side,*items in rows:
    keys=set(map(norm,items))
    assert not keys&deny,keys&deny
    sets[side is dev].update(keys)
assert not sets[0]&sets[1]
assert len({r[1] for r in rows})==len({r[2] for r in rows})==len(rows)
assert len({r[-1] for r in rows if len(r)==7})==48
cfg=dict(dev_id='dev-20261227-speaker-01',train_id='train-20261227-speaker-01',train=train,dev=dev,video=videos,dev_video=dv,
    eval_sha256=hashlib.sha256(tsv.encode()).hexdigest(),iv_sha256=sha(v/'split-v2.json'),
    initial='97eab8f1977741c7963f299c25dd180e9b2c7fb052121f74badaafa1423d0bd4',
    seed=20261227,steps=[10,20],lr=1e-5,negative_margin=.35,positive_margin=.75,weight=.25)
print(len(train),len(dev),len(rows),np.mean([p['similarity'] for p in train]))
with open('inputs.json','x') as f:json.dump(cfg,f,indent=1)
