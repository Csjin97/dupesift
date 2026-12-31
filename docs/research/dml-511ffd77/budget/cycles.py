"""Measure only descendants of the evaluation shell. Windows, Python 3."""
import ctypes as c, ctypes.wintypes as w, time, sys, json
from pathlib import Path
kernel=c.WinDLL('kernel32',use_last_error=True)
def api(name, result, *args):
    f=getattr(kernel,name)
    f.restype=result
    f.argtypes=args
    return f
class Entry(c.Structure):
    _fields_=[('size',w.DWORD),('ref',w.DWORD),('pid',w.DWORD),('heap',c.c_size_t),('mod',w.DWORD),('threads',w.DWORD),('ppid',w.DWORD),('pri',w.LONG),('flags',w.DWORD),('exe',w.WCHAR*260)]
snap=api('CreateToolhelp32Snapshot',w.HANDLE,w.DWORD,w.DWORD)
first=api('Process32FirstW',w.BOOL,w.HANDLE,c.POINTER(Entry))
nxt=api('Process32NextW',w.BOOL,w.HANDLE,c.POINTER(Entry))
close=api('CloseHandle',w.BOOL,w.HANDLE)
op=api('OpenProcess',w.HANDLE,w.DWORD,w.BOOL,w.DWORD)
query=api('QueryProcessCycleTime',w.BOOL,w.HANDLE,c.POINTER(c.c_ulonglong))
wait=api('WaitForSingleObject',w.DWORD,w.HANDLE,w.DWORD)
root=int(sys.argv[1])
flag=Path(sys.argv[2])
parent=op(0x100000,False,root)
assert parent
seen={}
peak=0
start=time.monotonic()
while not flag.exists() and wait(parent,0)==258 and time.monotonic()-start<600:
    h=snap(2,0)
    assert h!=c.c_void_p(-1).value
    e=Entry()
    e.size=c.sizeof(e)
    table={}
    valid=first(h,c.byref(e))
    while valid:
        table[e.pid]=(e.ppid,e.exe.lower())
        valid=nxt(h,c.byref(e))
    close(h)
    active=0
    for pid,(ppid,exe) in table.items():
        if exe not in ('ffmpeg.exe','ffprobe.exe','dupesift-server.exe'):continue
        for _ in range(10):
            if ppid==root:break
            if ppid not in table:break
            ppid=table[ppid][0]
        if ppid!=root:continue
        if pid not in seen:
            handle=op(0x101000,False,pid)
            if handle:seen[pid]=(handle,exe.split('.')[0])
        if exe=='ffmpeg.exe':active+=1
    peak=max(peak,active)
    time.sleep(.01)
data={'peak_ffmpeg':peak}
for handle,name in seen.values():
    cycles=c.c_ulonglong()
    assert query(handle,c.byref(cycles))
    data[name+'_count']=data.get(name+'_count',0)+1
    data[name+'_cycles']=data.get(name+'_cycles',0)+cycles.value
    close(handle)
close(parent)
flag.with_suffix('.json').write_text(json.dumps(data))
