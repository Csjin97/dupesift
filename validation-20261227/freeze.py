"""Freeze a new split once, before running any student or product inference."""
from prepare import P,decode,cuts,json,hashlib,media
from itertools import combinations,product,zip_longest
import csv
def sha(path):
    return hashlib.sha256(P(path).read_bytes()).hexdigest()
def write(name,value):
    with open(name,'x',encoding='utf8',newline='\n') as f:
        json.dump(value,f,indent=1,ensure_ascii=False)
s=json.loads(P('split.json').read_text())
inputs=json.load(open('v2-input.json'))
films=json.load(open('cleared-films.json'))
sources={k:dict(group=v[1],title=v[2],license=v[3],sha1=r['source_sha1'])
         for r in csv.DictReader(open('candidates.csv')) for k in [r['commons_page_id']] for v in [s['sources'][k]]}
for i,v in films.items():
    sources[i]=dict(group=v['author'],title=v['title'],license=v['license'],sha1=v['checksum'])
positive=[]
for i,v in inputs.items():
    n=len(decode(i))
    if n<12: continue
    sources[i]=dict(group=v['user'],title=v['title'],license=v['LicenseShortName'],sha1=v['sha1'])
    positive.append((i,n))
assert len(positive)>=23
for i,v in sources.items():
    with open(media(i),'rb') as f: assert hashlib.file_digest(f,'sha1').hexdigest()==v['sha1']
assert len(set(v['sha1'] for v in sources.values()))==len(sources)
pairs={}
def add(kind,i,a,b,**extra):
    key=f'{kind}-{i}-{a}-{b}'
    assert key not in pairs
    pairs[key]=dict(kind=kind,source=i,a=a,b=b,**extra)
for kind,i in [('mask',s['mask_left_quarter']),('insert',s['insert_black_2s_at_6s'])]:
    for t in s['positive_12s_starts']:add(kind,i,t,t,legacy=True)
# Prefer disjoint 12s windows. Rotate authors before using offset variants.
windows=[]
for phase in [0,6,3,9,1,2,4,5,7,8,10,11]:
    for t in range(phase,49,12):
        for i,n in positive:
            if t+12<=n:windows.append((i,t))
assert len(windows)>=290
for j,(i,t) in enumerate(windows[:290]):
    if j<100:
        other=positive[(next(k for k,x in enumerate(positive) if x[0]==i)+1)%len(positive)][0]
        add('partial',i,t,0,context=other,offset=3,length=4+j%3,crop=28+8*(j%4))
    elif j%2:add('mask',i,t,t,width=[64,88,112][j%3])
    else:add('insert',i,t,t,band=32+16*(j%3))
for x,y in combinations([1275,1395,3339],2):
    for a,b in product(range(x,x+60,6),range(y,y+60,6)):
        add('podium','194067815',a,b)
for a,b in s['negative_6s_starts']['202129679']:add('edit','202129679',a,b,legacy=True)
choices=[[(i,t) for t in cuts(i)] for i in films]
chosen=[x for row in zip_longest(*choices) for x in row if x][:196]
assert len(chosen)==196
for i,t in chosen:add('edit',i,t-6,t)
assert len(pairs)==800
for i,windows in s['negative_6s_starts'].items():
    for a,b in windows:assert any((r['source'],r['a'],r['b'])==(i,a,b) for r in pairs.values())
split=dict(id='iv-20261227-v2',parent=s['id'],training_allowed=False,tuning_allowed=False,
           files={f:sha(f) for f in ['split.json','channels.json','models.sha256','prepare.py','freeze.py','score.py']},
           fps=1,threshold=.70,min_aligned_hits=3,sources=sources,pairs=pairs)
write('split-v2.json',split)
write('lock-v2.json',{'split-v2.json':sha('split-v2.json')})
print(len(sources),len(set(v['group'] for v in sources.values())),sha('split-v2.json'))
