import time,os,sys,json,hashlib,subprocess
from pathlib import Path
start=time.perf_counter()
import torch,numpy as np
p=Path(__file__).resolve().parent
out=p
m=out.parent/'gpu-lab-b94f6c62/student_medium256_ep30_v1.fp16.onnx'
dirs=[p/'trt/tensorrt_libs',Path(torch.__file__).parent/'lib']
keep=[os.add_dll_directory(str(d)) for d in dirs if d.exists()]
os.environ['PATH']=os.pathsep.join(map(str,dirs))+os.pathsep+os.environ['PATH']
import tensorrt as trt
sha=lambda b:hashlib.sha256(b).hexdigest()
gpu=torch.cuda.get_device_properties(0)
meta=dict(model=sha(m.read_bytes()),trt=trt.__version__,gpu=gpu.name,cc=[gpu.major,gpu.minor],cuda=torch.version.cuda,driver=subprocess.check_output(['nvidia-smi','--query-gpu=driver_version','--format=csv,noheader']).decode().strip(),shape=[16,3,256,256],level=2,workspace=2**30,tf32=False,strong=True)
key=sha(json.dumps(meta,sort_keys=True).encode())
file=p/(key+'.plan')
log=trt.Logger(trt.Logger.ERROR)
runtime=trt.Runtime(log)
def build():
 builder=trt.Builder(log)
 net=builder.create_network(1<<int(trt.NetworkDefinitionCreationFlag.STRONGLY_TYPED))
 parser=trt.OnnxParser(net,log)
 assert parser.parse(m.read_bytes())
 cfg=builder.create_builder_config()
 cfg.clear_flag(trt.BuilderFlag.TF32)
 cfg.builder_optimization_level=2
 cfg.set_memory_pool_limit(trt.MemoryPoolType.WORKSPACE,2**30)
 profile=builder.create_optimization_profile()
 profile.set_shape('input',*([tuple(meta['shape'])]*3))
 cfg.add_optimization_profile(profile)
 data=builder.build_serialized_network(net,cfg)
 assert data
 return bytes(data)
stream=torch.cuda.current_stream()
x=torch.zeros(meta['shape'],device='cuda')
y=torch.empty((16,512),device='cuda')
sample=torch.from_numpy(np.random.default_rng(121).standard_normal(meta['shape'],dtype='f'))
torch.cuda.synchronize()
t=time.perf_counter()
if sys.argv[1]=='build':
 data=build()
 tmp=file.with_suffix('.new')
 tmp.write_bytes(data)
 tmp.replace(file)
 (p/'digest').write_text(sha(data))
else:
 data=file.read_bytes()
 assert sha(data)==(p/'digest').read_text()
eng=runtime.deserialize_cuda_engine(data)
ctx=eng.create_execution_context()
assert ctx.set_input_shape('input',tuple(meta['shape']))
assert ctx.set_tensor_address('input',x.data_ptr())
assert ctx.set_tensor_address('output',y.data_ptr())
def execute():assert ctx.execute_async_v3(stream.cuda_stream)
x.copy_(sample)
execute()
v=y.cpu().numpy()
done=time.perf_counter()
if sys.argv[1]=='build':np.save(p/'ref.npy',v)
diff=float(np.abs(v-np.load(p/'ref.npy')).max())
assert diff==0 and np.isfinite(v).all()
r=dict(mode=sys.argv[1],bytes=len(data),hash=sha(data),init=done-t,process_s=done-start,max_diff=diff,**meta)
print(r,flush=True)
with (out/'cache.jsonl').open('a') as f:print(json.dumps(r),file=f)
if sys.argv[1]=='copy':
 from transfer import test
 test(x,y,execute,out)
