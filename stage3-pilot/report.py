"""Postprocess saved judgments only. No inference or training."""
import csv,json
from collections import defaultdict
from pathlib import Path
import numpy as np
p=Path('paired-01')
v=Path('../validation-20261227')
data=json.load(open(p/'iv-results.json'))
base=json.load(open(v/'results-v2.json'))
s=json.load(open(v/'split-v2.json',encoding='utf8'))
assert data['frames']==base['frames'] and data['sha256']==base['sha256']
def table(name,cols,rows):
    with open(p/name,'w',encoding='utf-8-sig',newline='') as f:
        w=csv.writer(f)
        w.writerow(cols.split())
        w.writerows(rows)
totals,groups,events,macro,deltas=[],[],[],[],[]
for prec in ('float','int8'):
    d=base[prec]|data[prec]
    product=d['P']['rows']
    for name in 'PACH':
        rows=d[name]['rows']
        assert rows.keys()==s['pairs'].keys()
        buckets=defaultdict(list)
        by_group=defaultdict(list)
        for k,r in rows.items():
            a=product[k]
            meta=s['pairs'][k]
            src=meta['source']
            group=s['sources'][src]['group']
            kind=meta['kind']
            pos,hit=r['positive'],r['accepted']
            fp=not pos and hit
            new=fp and not a['accepted']
            lost=pos and a['accepted'] and not hit
            if fp or lost:
                events.append([prec,name,'newFP' if new else 'lostTP' if lost else 'sharedFP',kind,group,src,
                               meta['a'],meta['b'],meta.get('context',''),r['peak'],r['hits'],k])
            vals=([1,fp,new,lost,pos and hit,not pos and r['hits']>=2,0 if pos else r['hits']],r['rates'])
            for pair in [('all','all'),(kind,'all'),(kind,group)]:buckets[pair].append(vals)
            by_group[(pos,group)].append(hit)
        for (kind,g),ls in buckets.items():
            rates=[x for _,r in ls for x in r]
            quant=np.quantile(rates,[.05,.1],method='inverted_cdf').tolist() if rates else ['','']
            line=[prec,name,kind,g,*np.sum([v for v,_ in ls],axis=0),len(rates),*quant]
            (totals if g=='all' else groups).append(line)
        macro.append([prec,name,*[float(np.mean([np.mean(h) for (pos,_),h in by_group.items() if pos==pol])) for pol in (False,True)]])
    for ref in 'PAC':
        for kind in ['all','podium','edit','partial','mask','insert']:
            keys=[k for k in product if kind=='all' or s['pairs'][k]['kind']==kind]
            def accepted(n,pos):
                return {k for k in keys if product[k]['positive']==pos and d[n]['rows'][k]['accepted']}
            f0,f1=accepted(ref,False),accepted('H',False)
            t0,t1=accepted(ref,True),accepted('H',True)
            deltas.append([prec,ref,kind,len(f1-f0),len(f0-f1),len(t0-t1),len(t1-t0)])
cols='precision model kind group pairs FP newFP lostTP TP repeatNeg negHits GT p05 p10'
table('summary.csv',cols,totals)
table('groups.csv',cols,groups)
table('events.csv','precision model event kind group source startA startB context peak hits pair',events)
table('macro.csv','precision model equalGroupFPR equalGroupRecall',macro)
table('delta.csv','precision H_vs kind newFP resolvedFP lostTP gainedTP',deltas)
for line in totals:
    if line[2]=='all':print(*line)
assert len(totals)==48
accepted=all(row[5]<185 and row[7]==0 for row in totals if row[1:3]==['H','all'])
print('pass',accepted)
