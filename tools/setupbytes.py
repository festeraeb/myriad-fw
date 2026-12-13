#!/usr/bin/env python3
# setupbytes.py N : the 8 bytes of the N-th SETUP packet seen by usbmon, read through the timing channel (calibrated at the same hook).
import sys,os
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
import rdreg
N=int(sys.argv[1])
def t(nib,addr=None):
    d={"SETUP_REPORT":1,"SETUP_N":N,"SETUP_NIB":nib}
    if addr is None: d["SETUP_CAL"]=1
    else: d["SETUP_ADDR"]=addr
    rdreg.build(rdreg.D+"/usb/usbmon.s",d,"/tmp/_sb.mvcmd"); return float(rdreg.run("/tmp/_sb.mvcmd"))
# calword = 0x00c3a5f2: nibble0 = 2, nibble5 = 0xc
c0=t(0); c5=t(5); step=(c5-c0)/10; base=c0-2*step
print("cal",c0,c5,"step",step,flush=True)
for off in (0x100,0x104):
    w=0
    for n in range(8):
        x=t(n,"0x%x"%(0x701C0000+off)); v=round((x-base)/step)-1; w|=max(0,min(15,v))<<(4*n)
    print("setup %d word @%x = 0x%08x"%(N,off,w),flush=True)
