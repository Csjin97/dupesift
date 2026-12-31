"""Compare bound CPU FP32 and bound graph RGB8 on DirectML with changing inputs."""
import hashlib, sys, time
from pathlib import Path
import numpy as np
import onnx
from onnx import helper as h, numpy_helper as nh
import onnxruntime as ort
import psutil

model = Path('vendor/models/student_medium256_ep30_v1.onnx')
rgb = np.load(sys.argv[1], mmap_mode='r')
assert hashlib.sha256(rgb).hexdigest() == '3bc17e0b43bbee459266c2848843cb95e04116390554270a2f9f341de6e8d8da'
std = np.array([.229,.224,.225], 'f')
a, b = 1/(255*std), -np.array([.485,.456,.406],'f')/std
m = onnx.load(model)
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
def make(source,n=2):
    s = ort.InferenceSession(source,opt,providers=['DmlExecutionProvider'])
    assert s.get_providers()[0]=='DmlExecutionProvider'
    s.disable_fallback()
    io = s.io_binding()
    out = np.empty((n,512),'f')
    io.bind_output(s.get_outputs()[0].name,'cpu',0,np.float32,out.shape,out.ctypes.data)
    key = s.get_inputs()[0].name
    def run(x):
        io.bind_cpu_input(key,x)
        io.synchronize_inputs()
        s.run_with_iobinding(io)
        io.synchronize_outputs()
        io.clear_binding_inputs()
        return out
    return run
host,graph = make(str(model)),make(m.SerializeToString())
wide = make(str(model),16)
def prep(x):
    return np.ascontiguousarray((x.astype('d')*a+b).astype('f').transpose(0,3,1,2))
scores = []
unequal = 0
batch_scores = []
batch_diff = 0
for i in range(0,len(rgb)-15,16):
    x = prep(rgb[i:i+16])
    y = np.vstack([host(v).copy() for v in np.split(x,8)])
    z = wide(x)
    batch_diff += (y.view('u4')!=z.view('u4')).any(1).sum()
    y,z = y.astype('d'),z.astype('d')
    batch_scores.extend((y*z).sum(1)/(np.linalg.norm(y,axis=1)*np.linalg.norm(z,axis=1)))
assert np.isfinite(batch_scores).all()
print('batch_16_vs_2,unequal,mincos',len(batch_scores),batch_diff,min(batch_scores),flush=True)
if '--release-wide' in sys.argv:
    del wide
for i in range(0,len(rgb),2):
    x = np.array(rgb[i:i+2])
    y,z = host(prep(x)),graph(x)
    unequal += (y.view('u4')!=z.view('u4')).any(1).sum()
    y,z = y.astype('d'),z.astype('d')
    scores.extend((y*z).sum(1)/(np.linalg.norm(y,axis=1)*np.linalg.norm(z,axis=1)))
assert np.isfinite(scores).all()
print('frames,unequal,mincos',len(scores),unequal,min(scores),flush=True)
x = np.array(rgb[:256])
chunks = [np.split(prep(x),128),np.split(x,128)]
process = psutil.Process()
print('round,fp32_ms,rgb8_ms,private_mib',flush=True)
for r in range(120):
    times = [0,0]
    for k in ([0,1] if r%2==0 else [1,0]):
        run = [host,graph][k]
        t = time.perf_counter()
        for v in chunks[k]:
            run(v)
        times[k] = round((time.perf_counter()-t)*1000,3)
    print(r,*times,round(process.memory_info().private/1048576,3),sep=',',flush=True)
