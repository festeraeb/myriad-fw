#!/usr/bin/env python3
# callblob.py : load LEON payloads into the monitor's CMX scratch window over bulk and call them. Run with sudo on the machine the stick is plugged into.
import os,sys,struct,fcntl,ctypes
exec(open('/tmp/probe/bulkecho.py').read().split('print("echo   :"')[0])
def xferw(out): bulk(0x01,out); return bulk(0x81,None,512)
def load(addr,blob):
    blob=blob+b'\0'*(-len(blob)%4)
    r=xferw(b'L\0\0\0'+struct.pack('<I',addr)+b'\0'*8+blob); return struct.unpack('<I',r[:4])[0]
def call(addr,a0=0,a1=0):
    return struct.unpack('<I',xferw(b'C\0\0\0'+struct.pack('<III',addr,a0,a1))[:4])[0]
S=0x701E0000
add=open('/tmp/probe/add.bin','rb').read(); print("loaded add:",load(S,add),"bytes")
for a,b in ((2,3),(0x12345678,0x11111111),(0xffffffff,1)):
    r=call(S,a,b); print("add(0x%x,0x%x) = 0x%08x %s"%(a,b,r,"OK" if r==(a+b)&0xffffffff else "FAIL"))
sl=open('/tmp/probe/sumloop.bin','rb').read(); print("loaded sumloop:",load(S+0x100,sl),"bytes")
r=call(S+0x100,1000); print("sum(1..1000) = %d %s"%(r,"OK" if r==500500 else "FAIL"))
r=call(S,7,8); print("re-call add after loading a second blob: %d %s"%(r,"OK" if r==15 else "FAIL"))
print("bad address (outside window):  0x%08x (0xBAD0BAD0 = refused)"%call(0x70180000,1,2))
print("bad address (misaligned):      0x%08x"%call(S+2,1,2))
if len(sys.argv)>1 and sys.argv[1]=='crash':
    load(S+0x200,open('/tmp/probe/crash.bin','rb').read()); print("calling the crashing payload; the chip should reset into the boot ROM...")
    try: call(S+0x200)
    except Exception as e: print("call ended with",type(e).__name__)
else:
    try: bulk(0x01,b'R')
    except Exception as e: print("reset sent")
