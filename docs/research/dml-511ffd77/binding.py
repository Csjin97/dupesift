"""FP32 DirectML copy upper bound. Use DEV RGB .npy as the sole argument."""
import sys, time
from pathlib import Path
import numpy as np
import onnxruntime as ort

opt = ort.SessionOptions()
opt.enable_mem_pattern = False
opt.intra_op_num_threads = 2
opt.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
opt.log_severity_level = 3
s = ort.InferenceSession(str(Path('vendor/models/student_medium256_ep30_v1.onnx')), opt, providers=['DmlExecutionProvider'])
assert s.get_providers()[0] == 'DmlExecutionProvider'
s.disable_fallback()
rgb = np.load(sys.argv[1], mmap_mode='r')
std = np.array([.229,.224,.225], 'f')
a,b = 1/(255*std),-np.array([.485,.456,.406],'f')/std
frames = np.ascontiguousarray((rgb[:256].astype('d')*a+b).astype('f').transpose(0,3,1,2))
for n in (2,4,8,16):
    chunks = np.split(frames,256//n)
    out = np.empty((n,512), 'f')
    name = s.get_outputs()[0].name
    keep, bindings = [], {}
    for device in ('cpu','dml'):
        bindings[device] = []
        for arr in chunks:
            val = ort.OrtValue.ortvalue_from_numpy(arr,device,0)
            keep.append(val)
            io = s.io_binding()
            io.bind_ortvalue_input('input',val)
            io.bind_output(name,'cpu',0,np.float32,out.shape,out.ctypes.data)
            io.synchronize_inputs()
            bindings[device].append(io)
    def invoke(mode,i):
        if mode == 'normal':
            return s.run(None,{'input':chunks[i]})[0]
        io = bindings[mode][i]
        s.run_with_iobinding(io)
        io.synchronize_outputs()
        return out
    for i in range(len(chunks)):
        ref = invoke('normal',i)
        for key in bindings:
            np.testing.assert_allclose(invoke(key,i),ref,rtol=1e-5,atol=1e-5)
    modes = ['normal','cpu','dml']
    for order in [modes,modes[::-1]]*2:
        for key in order:
            start = time.perf_counter()
            for i in range(len(chunks)):
                invoke(key,i)
            print(n,key,round((time.perf_counter()-start)*1000,3),flush=True)
