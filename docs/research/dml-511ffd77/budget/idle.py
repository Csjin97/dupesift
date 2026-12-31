"""Classify Windows activity at a boundary without persisting user input times."""
import ctypes as c
info=(c.c_uint32*2)(8,0)
if not c.windll.user32.GetLastInputInfo(c.byref(info)):
    print("unknown")
else:
    dt=(c.windll.kernel32.GetTickCount()-info[1]) & 0xffffffff
    print('active' if dt<60000 else 'idle')
