"""Aggregate by source group. Retain exact source IDs and offsets in events-v2.csv."""
from collections import defaultdict
import csv,json
s=json.load(open('split-v2.json',encoding='utf8'))
stats=defaultdict(lambda:[0]*6)
with open('summary-v2.csv',encoding='utf8') as f:
    for row in csv.DictReader(f):
        i=row['source']
        if i=='all':continue
        group=s['sources'][i]['group']
        key=(row['precision'],row['model'],row['kind'],group)
        for j,col in enumerate(['pairs','FP','newFP','lostTP','TP','repeatedNeg']):
            stats[key][j]+=int(row[col])
with open('groups-v2.csv','w',encoding='utf-8-sig',newline='') as f:
    w=csv.writer(f)
    w.writerow('precision model kind group pairs FP newFP lostTP TP repeatedNeg'.split())
    for key,counts in stats.items():w.writerow([*key,*counts])
with open('times-v2.csv','w',encoding='utf-8-sig',newline='') as f,open('events-v2.csv') as src:
    w=csv.writer(f)
    w.writerow('precision model event kind group source fromA toA fromB toB hits peak'.split())
    for r in csv.DictReader(src):
        if r['event']=='lost':continue
        i=r['source']
        a,b=int(r['startA']),int(r['startB'])
        w.writerow([r['precision'],r['model'],r['event'],r['kind'],s['sources'][i]['group'],i,a,a+6,b,b+6,r['hits'],r['peak']])
