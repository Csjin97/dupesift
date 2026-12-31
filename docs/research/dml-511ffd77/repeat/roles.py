"""Measure cycle cost by FFmpeg command type for this evaluation process tree only."""
from pathlib import Path
import sys, json, time, ctypes as c, ctypes.wintypes as w
import psutil
kernel=c.WinDLL('kernel32',use_last_error=True)
op=kernel.OpenProcess
op.argtypes=(w.DWORD,w.BOOL,w.DWORD)
op.restype=w.HANDLE
close=kernel.CloseHandle
close.argtypes=(w.HANDLE,)
query=kernel.QueryProcessCycleTime
query.argtypes=(w.HANDLE,c.POINTER(c.c_ulonglong))
times=kernel.GetProcessTimes
times.argtypes=(w.HANDLE,)+(c.POINTER(c.c_ulonglong),)*4
root=psutil.Process(int(sys.argv[1]))
done=Path(sys.argv[2])
seen={}
start=time.monotonic()
while not done.exists() and root.is_running() and time.monotonic()-start<600:
    for proc in root.children(recursive=True):
        if proc.pid in seen:continue
        try:
            if proc.name().lower()!='ffmpeg.exe':continue
            h=op(0x1000,False,proc.pid)
            if not h:continue
            seen[proc.pid]=(h,'unclassified')
            args=proc.cmdline()[1:]
            if '-filter_complex' in args and '[grayout]' in args and '[rgbout]' in args:
                role='split_audio' if 'chromaprint' in args else 'split_video'
            else:
                role=' '.join(x for x in args if x.startswith('-') and x[1:].replace('_','').replace(':','').isalnum())
            seen[proc.pid]=(h,role)
        except psutil.Error:continue
    time.sleep(.005)
stats={}
for h,role in seen.values():
    v=c.c_ulonglong()
    assert query(h,c.byref(v))
    begin,end,kt,ut=[c.c_ulonglong() for _ in range(4)]
    assert times(h,c.byref(begin),c.byref(end),c.byref(kt),c.byref(ut)) and end.value>begin.value
    close(h)
    info=stats.setdefault(role,[0,0,0])
    info[0]+=1
    info[1]+=v.value
    info[2]+=end.value-begin.value
done.with_suffix('.json').write_text(json.dumps(stats))
