#!/usr/bin/env python3
# rdinit.py <addr> [defs...] : read a register AFTER usbmon.s has run its init (build with READ_ADDR/READ_NIB hook), via fault-code timing.
import sys,os,subprocess
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
import rdreg
D=rdreg.D; STEP=float(os.environ.get("USTEP","0.65")); OFF=float(os.environ.get("UOFF","0.4"))
def read(addr,extra=[],n=8):
    v=0;raw=[]
    for i in range(n):
        d={"READ_ADDR":addr,"READ_NIB":i}; d.update({k:1 for k in extra})
        rdreg.build(D+"/usb/usbmon.s",d,"/tmp/_ri.mvcmd")
        t=rdreg.run("/tmp/_ri.mvcmd"); raw.append(t)
        try: k=round((float(t)-OFF)/STEP)-1
        except: return None,raw
        v|=max(0,min(15,k))<<(4*i)
    return v,raw
if __name__=="__main__":
    v,raw=read(sys.argv[1],sys.argv[2:])
    print(sys.argv[1],"=",("0x%08x"%v) if v is not None else None,raw)
