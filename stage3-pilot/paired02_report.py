import json,csv
from pathlib import Path
from collections import defaultdict
folder=Path('paired-02')
def read(f):return json.loads((folder/f).read_text())
s=json.load(open('dev-v2.json',encoding='utf8'))
summary=read('dev.json')
results={'P':read('P.json'),'A':read('A.json'),**read('step-%s.json'%summary['selected'])}
with open(folder/'groups.csv','w',newline='',encoding='utf-8-sig') as g,open(folder/'events.csv','w',newline='',encoding='utf-8-sig') as f:
    w=csv.writer(g)
    e=csv.writer(f)
    w.writerow('precision model kind group pairs FP newFP TP lostTP gainedTP'.split())
    e.writerow('precision model event pair source_a start_a source_b start_b'.split())
    for prec in ('float','int8'):
        for name,r in results.items():
            groups=defaultdict(lambda:[0]*6)
            for p in s['pairs']:
                key=p['id']
                i=p['source_a']
                c=p['kind']
                kind='fp' if c=='fixed' else 'tp'
                hit=key in r[prec][kind]
                ref=key in results['P'][prec][kind]
                vals=[1,hit and kind=='fp',hit and not ref and kind=='fp',hit and kind=='tp',ref and not hit and kind=='tp',hit and not ref and kind=='tp']
                for group in ['all',s['sources'][i]['group']]:
                    z=groups[c,group]
                    for j,v in enumerate(vals):z[j]+=v
                if hit!=ref:
                    e.writerow([prec,name,('newFP' if hit else 'resolvedFP') if kind=='fp' else ('gainedTP' if hit else 'lostTP'),key,i,p['a'],p['source_b'],p['b']])
            a=summary[name][prec] if name in 'PA' else summary['steps'][str(summary['selected'])][name][prec]
            for j,col in enumerate(['fp','new','tp','lost'],1):
                assert sum(t[j] for (_,grp),t in groups.items() if grp=='all')==a[col]
            for k,t in groups.items():w.writerow([prec,name,*k,*t])
