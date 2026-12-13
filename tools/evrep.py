#!/usr/bin/env python3
# evrep.py [first] [last] [defs] : word of the k-th event after the first SETUP, read nibble by nibble (report fires in the event handler).
import sys,os
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
import rdreg
def t(k,nib,cal=False,extra={}):
    d={"EVREP":k,"EVNIB":nib}; d.update(extra)
    if cal: d["EVCAL"]=1
    rdreg.build(rdreg.D+"/usb/usbmon.s",d,"/tmp/_er.mvcmd"); return float(rdreg.run("/tmp/_er.mvcmd"))
if __name__=="__main__":
    a,b=int(sys.argv[1]),int(sys.argv[2])
    c0=t(1,0,True); c1=t(1,5,True); step=(c1-c0)/11   # calword nibble0=2, nibble5=0xc -> 10 levels apart
    c0=c0-2*step
    print("cal",c0,step,flush=True)
    for k in range(a,b+1):
        w=0; raw=[]
        for n in range(4):
            x=t(k,n); raw.append(x); v=round((x-c0)/step)-1; w|=max(0,min(15,v))<<(4*n)
        print("event %d word&0xffff=0x%04x ep=%d type=%d status=%d raw=%s"%(k,w,(w>>1)&0x1f,(w>>6)&0xf,(w>>12)&0xf,[round(r,2) for r in raw]),flush=True)
