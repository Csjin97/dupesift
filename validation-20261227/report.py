import json,csv,hashlib
from pathlib import Path
from collections import defaultdict
import numpy as np
s=json.load(open('split-v2.json',encoding='utf8'))
d=json.load(open('results-v2.json'))
assert d['sha256']==hashlib.sha256(Path('split-v2.json').read_bytes()).hexdigest()
v1=json.load(open('results.json'))
with open('summary-v2.csv','w',newline='',encoding='utf8') as f, open('events-v2.csv','w',newline='',encoding='utf8') as g:
    w,e=csv.writer(f),csv.writer(g)
    w.writerow('precision model kind source pairs FP newFP lostTP TP repeatedNeg negativeHits GT p05 p10'.split())
    e.writerow('precision model kind source startA startB event hits peak pair context'.split())
    for prec in ['float','int8']:
        base=d[prec]['P']['rows']
        for m in 'PSBA':
            rows=d[prec][m]['rows']
            assert len(rows)==800 and rows.keys()==s['pairs'].keys()
            prev=v1[prec][m]['rows']
            checked=set()
            groups=defaultdict(list)
            for k,r in rows.items():
                p=s['pairs'][k]
                i,a,b,c=p['source'],p['a'],p['b'],p['kind']
                old=f'{i}-{a}' if r['positive'] else f'{i}-{a}-{b}'
                if old in prev:
                    checked.add(old)
                    if r['accepted']!=prev[old]['accepted']:print('v1 decision change',prec,m,old)
                fp=not r['positive'] and r['accepted']
                new=fp and not base[k]['accepted']
                lost=r['positive'] and base[k]['accepted'] and not r['accepted']
                if fp or lost:e.writerow([prec,m,c,i,a,b,'lost' if lost else 'new' if new else 'FP',r['hits'],r['peak'],k,p.get('context','')])
                for key in [('all','all'),(c,'all'),(c,i)]:
                    groups[key].append(([1,fp,new,lost,r['positive'] and r['accepted'],not r['positive'] and r['hits']>=2,0 if r['positive'] else r['hits']],r['rates']))
            assert checked==prev.keys()
            for (c,i),items in groups.items():
                rates=[x for _,rr in items for x in rr]
                q=np.quantile(rates,[.05,.1],method='inverted_cdf').tolist() if rates else ['','']
                w.writerow([prec,m,c,i,*np.sum([v for v,_ in items],axis=0),len(rates),*q])
