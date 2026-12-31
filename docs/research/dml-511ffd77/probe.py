"""Isolated DirectML comparison. Arguments: RGB .npy and FP16 .onnx."""
import hashlib, json, sys, time
from pathlib import Path
import numpy as np
import onnx
from onnx import helper as h, numpy_helper as nh
import onnxruntime as ort

rgb, half = map(Path, sys.argv[1:])
root = Path('vendor/models')
spec = json.loads((root / 'model.json').read_bytes())
base = root / spec['onnx_file']
for p, sha in [(base, spec['onnx_sha256']), (half, '07991a1375287039f1d8faf904477849e19e4da6e9a8de068bf5027a3bfd8d5c')]:
    assert hashlib.sha256(p.read_bytes()).hexdigest() == sha.lower()
x = np.load(rgb, mmap_mode='r')
assert x.dtype == np.uint8 and x.shape == (2878, 256, 256, 3)
print('RGB', hashlib.sha256(x).hexdigest(), flush=True)
mean, std = [np.array(spec['input'][k], np.float32) for k in ('mean','std')]
a, b = 1 / (255 * std), -mean / std
m = onnx.load(base)
g = m.graph
name = g.input[0].name
g.input[0].CopyFrom(h.make_tensor_value_info('rgb', onnx.TensorProto.UINT8, ['N',256,256,3]))
g.initializer.extend([nh.from_array(v.reshape(1,3,1,1), k) for k,v in [('scale_rgb',a),('bias_rgb',b)]])
nodes = [
    h.make_node('Transpose',['rgb'],['chw'],perm=[0,3,1,2]),
    h.make_node('Cast',['chw'],['float_rgb'],to=onnx.TensorProto.FLOAT),
    h.make_node('Mul',['float_rgb','scale_rgb'],['scaled_rgb']),
    h.make_node('Add',['scaled_rgb','bias_rgb'],[name])]
for node in nodes[::-1]:
    g.node.insert(0,node)
onnx.checker.check_model(m)
opt = ort.SessionOptions()
opt.enable_mem_pattern = False
opt.intra_op_num_threads = 2
opt.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
opt.log_severity_level = 3
sessions = {}
for k,source in [('fp32',str(base)), ('rgb8',m.SerializeToString()), ('fp16',str(half))]:
    s = ort.InferenceSession(source, opt, providers=['DmlExecutionProvider'])
    assert s.get_providers()[0] == 'DmlExecutionProvider'
    s.disable_fallback()
    sessions[k] = s
# Precompute host input outside timing, emulating Rust's fused multiply-add.
def normalized(r):
    return np.ascontiguousarray((r.astype(np.float64)*a+b).astype('f').transpose(0,3,1,2))

for n in (2,16):
    batches = [np.array(x[i:i+n]) for i in range(0, 256, n)]
    host = [normalized(v) for v in batches]
    def run(k, i):
        return sessions[k].run(None, {'rgb':batches[i]} if k=='rgb8' else {name:host[i]})[0]
    for k in sessions:
        for _ in range(5):
            run(k,0)
    for order in (list(sessions), list(sessions)[::-1], list(sessions), list(sessions)[::-1]):
        for k in order:
            t = time.perf_counter()
            for i in range(len(host)):
                run(k,i)
            print('ms',n,k,round(1000*(time.perf_counter()-t),3),flush=True)
# Full DEV, including the tail. Compare raw model output before PCA/storage.
scores = {k:[] for k in ('rgb8','fp16')}
for i in range(0,len(x),16):
    batches = [np.array(x[i:i+16])]
    host = [normalized(batches[0])]
    z = {}
    for k in sessions:
        y = run(k,0).astype('d')
        z[k] = y / np.linalg.norm(y,axis=1,keepdims=True)
    for k in scores:
        scores[k].extend((z[k]*z['fp32']).sum(1))
for k,v in scores.items():
    assert len(v)==len(x) and np.isfinite(v).all()
    print('cos',k,len(v),min(v),np.mean(v),sum(np.array(v)<.99))
