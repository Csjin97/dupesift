"""Run from the split directory with the original Commons webms and model paths in models.sha256 order."""
import csv, hashlib, json, subprocess, sys
from pathlib import Path
import numpy as np
import onnxruntime as ort
from PIL import Image

def digest(p, algo="sha256"):
    with open(p, "rb") as f:
        return hashlib.file_digest(f, algo).hexdigest()

s = json.loads(Path("split.json").read_text())
excluded = json.loads(Path("channels.json").read_text(encoding="utf8"))
assert len({r["source_id"] for r in excluded}) == 101
for video, channel, *_ in s["sources"].values():
    assert all(video != r["source_id"] and channel.casefold() not in
               (r["channel"].split("/")[-1].casefold(), r["name"].casefold()) for r in excluded)
for r in csv.DictReader(open("candidates.csv")):
    assert digest(r["commons_page_id"]+".webm","sha1") == r["source_sha1"]
models = Path("models.sha256").read_text().splitlines()
assert len(sys.argv)==5
for line,path in zip(models,sys.argv[1:]):
    assert digest(path)==line.split()[0]

frames, pairs = [], {}
def decode(i,t,n):
    b=subprocess.check_output(["ffmpeg","-v","error","-threads","2","-ss",str(t),"-i",i+".webm",
        "-vf","fps=1,scale=256:256","-frames:v",str(n),"-pix_fmt","rgb24","-f","rawvideo","-"])
    a=np.frombuffer(b,np.uint8).reshape(n,256,256,3)
    k=len(frames)
    frames.extend(a)
    return list(range(k,k+n))

for i,windows in s["negative_6s_starts"].items():
    ids={t:decode(i,t,6) for t in sorted(set(sum(windows,[])))}
    for a,b in windows:
        pairs[f"{i}-{a}-{b}"]=(ids[a],ids[b],[])
for i in [s["mask_left_quarter"],s["insert_black_2s_at_6s"]]:
    for t in s["positive_12s_starts"]:
        a=decode(i,t,12)
        k=len(frames)
        if i==s["mask_left_quarter"]:
            m=np.array(frames[k-12:k])
            m[:,:,:64]=0
            frames.extend(m)
            b=list(range(k,k+12))
            gt=[(0,12,0)]
        else:
            frames.append(np.zeros_like(frames[0]))
            b=a[:6]+[k,k]+a[6:]
            gt=[(0,6,0),(6,12,2)]
        pairs[f"{i}-{t}"]=(a,b,gt)
report={"split":s["id"],"sha256":digest("split.json"),"frames":hashlib.sha256(np.array(frames)).hexdigest()}
opts=ort.SessionOptions()
opts.intra_op_num_threads=4
for name,path,size in zip("PSBA",sys.argv[1:],[256,224,224,256]):
    sess=ort.InferenceSession(path,opts,providers=["CPUExecutionProvider"])
    inp=sess.get_inputs()[0]
    print(name,inp.shape,flush=True)
    x=np.array([Image.fromarray(f).resize((size,size),Image.Resampling.BILINEAR) for f in frames])
    x=((x/255.-[.485,.456,.406])/[.229,.224,.225]).transpose(0,3,1,2).astype("float32")
    bs=inp.shape[0] if isinstance(inp.shape[0],int) else 8
    y=np.concatenate([sess.run(None,{inp.name:x[j:j+bs]})[0] for j in range(0,len(x),bs)]).reshape(len(x),512)
    y/=np.linalg.norm(y,axis=1,keepdims=True)
    assert np.isfinite(y).all()
    for precision,z in [("float",y),("int8",np.rint(y*127)/127)]:
        table=report.setdefault(precision,{})
        rows={}
        rates=[]
        for key,(a,b,gt) in pairs.items():
            sim=z[a]@z[b].T
            h=sim>=s["threshold"]
            peak=max(int(h.diagonal(d).sum()) for d in range(1-len(a),len(b)))
            rr=[float(h.diagonal(d)[lo:hi].mean()) for lo,hi,d in gt]
            rates.extend(rr)
            rows[key]=dict(positive=bool(gt),hits=int(h.any(1).sum()),peak=peak,
                accepted=peak>=s["min_aligned_hits"],rates=rr,max=float(sim.max()))
        base=table["P"]["rows"] if name!="P" else rows
        new=[k for k,r in rows.items() if not r["positive"] and r["accepted"] and not base[k]["accepted"]]
        lost=[k for k,r in rows.items() if r["positive"] and not r["accepted"] and base[k]["accepted"]]
        neg=[r["hits"] for r in rows.values() if not r["positive"]]
        summary=dict(new=new,lost=lost,negative_hits=neg,repeated=sum(n>=2 for n in neg),
            fp=sum(r["accepted"] and not r["positive"] for r in rows.values()),
            tp=sum(r["accepted"] and r["positive"] for r in rows.values()),
            quantiles=np.quantile(rates,[.05,.1],method="inverted_cdf").tolist())
        print(precision,summary,flush=True)
        table[name]=dict(summary=summary,rows=rows,sha256=digest(path))
Path("results.json").write_text(json.dumps(report,indent=2))
