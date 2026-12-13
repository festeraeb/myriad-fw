#!/usr/bin/env python3
# shaveprobe.py : read SHAVE register blocks through the monitor's peek; a bus error would trap -> chip reset (handled by the trap table).
import os,sys,struct,fcntl,ctypes
exec(open('/tmp/probe/bulkecho.py').read().split('print("echo   :"')[0])
def xferw(out): bulk(0x01,out); return bulk(0x81,None,512)
def peek(a): return struct.unpack('<I',xferw(b'P\0\0\0'+struct.pack('<I',a))[:4])[0]
def poke(a,v): return struct.unpack('<I',xferw(b'W\0\0\0'+struct.pack('<II',a,v))[:4])[0]
def show(a):
    try: print("0x%08x = 0x%08x"%(a,peek(a)),flush=True); return True
    except Exception as e: print("0x%08x -> %s (chip probably reset by a trap)"%(a,type(e).__name__)); return False
for tok in sys.argv[1:]:
    if '=' in tok:                       # addr=value : poke then read back
        a,v=[int(x,0) for x in tok.split('=')]
        try: poke(a,v); print("poke 0x%08x <- 0x%08x"%(a,v),flush=True)
        except Exception as e: print("poke failed",type(e).__name__); break
        if not show(a): break
        continue
    a=int(tok,0)
    if not show(a): break
else:
    try: bulk(0x01,b'R')
    except Exception: pass
