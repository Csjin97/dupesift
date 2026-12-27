"""Check all pair references against byte-identical materialized inputs and write portable tables."""
from dev_materialize import P,json,np,sha
import csv,collections
raw=P('dev-v2.json').read_bytes()
assert sha(raw)==P('dev-v2.sha256').read_text().split()[0]
s=json.loads(raw)
x=np.load('dev-v2.npy',mmap_mode='r')
assert sha(''.join(sha(a.tobytes()) for a in x).encode())==s['frame_bank_sha256']
def dump(name,fields,rows):
    with open(name,'w',encoding='utf8',newline='') as f:
        w=csv.writer(f,delimiter='\t',lineterminator='\n')
        w.writerow(fields.split())
        w.writerows(rows)
dump('dev-sources.tsv','source group uploader title license page url sha1 prefix_bytes seconds',
 [[i,*[r[k] for k in ['group','user','title','license','page','url','sha1','prefix','seconds']]] for i,r in s['sources'].items()])
rows=[]
groups=collections.Counter()
for p in s['pairs']:
    i,j=p['source_a'],p['source_b']
    a,b=p['a'],p['b']
    n=p['seconds']
    for key,src,t in [('frames_a',i,a),('frames_b',j,b)]:
        assert len(p[key])==n and min(p[key])>=0 and max(p[key])<len(x)
        assert 0<=t<=s['sources'][src]['seconds']-n
    group=s['sources'][i]['group']
    if p['kind']=='fixed':
        assert group==s['sources'][j]['group'] and i!=j and 'gt' not in p
        groups[group]+=1
        gt=['']*4
    else:
        d,e,z=p['gt']
        assert 0<=d<e<=n and 0<=z<=n-e+d
        gt=[d,e,z,z+e-d]
    rows.append([p['id'],p['kind'],group,i,a,a+n,j,b,b+n,*gt,p.get('width',''),p.get('crop','')])
dump('dev-pairs.tsv','pair_id kind group source_a start_a end_a source_b start_b end_b gt_a_start gt_a_end gt_b_start gt_b_end mask_width crop_each_edge',rows)
print(s['id'],sha(raw),len(x),len(rows),groups)
print('distinct negative source pairs',len({(p['source_a'],p['source_b']) for p in s['pairs'] if p['kind']=='fixed'}))
