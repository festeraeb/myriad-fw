#!/usr/bin/env python3
# evlog.py [extra defs] : read back the first events after the first SETUP (usbmon built with EVLOG) via the idle-report timing channel.
import sys,os
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
import rdreg
extra={k:1 for k in sys.argv[1:] if "=" not in k}; extra.update(dict(a.split("=") for a in sys.argv[1:] if "=" in a))
def t(addr,nib):
    d={"EVLOG":1,"IDLE_ADDR":addr,"IDLE_NIB":nib}; d.update(extra)
    rdreg.build(rdreg.D+"/usb/usbmon.s",d,"/tmp/_ev.mvcmd"); return float(rdreg.run("/tmp/_ev.mvcmd"))
c0=t("0x70180000",0); c1=t("0x70180000",1); step=(c1-c0)/4
print("cal",c0,c1,"step",step,flush=True)
for k in range(6):
    w=0
    for n in range(4):
        v=round((t("0x%x"%(0x701C0800+4*k),n)-c0)/step)
        w|=max(0,min(15,v))<<(4*n)
    ep=(w>>1)&0x1f; ty=(w>>6)&0xf; st=(w>>12)&0xf
    print("event %d low16=0x%04x  devspec=%d ep=%d type=%d status=%d"%(k,w,w&1,ep,ty,st),flush=True)
# also the SETUP packet bytes (D+0x100, D+0x104)
for off in (0x100,0x104):
    w=0
    for n in range(8):
        v=round((t("0x%x"%(0x701C0000+off),n)-c0)/step); w|=max(0,min(15,v))<<(4*n)
    print("setup word @%x = 0x%08x"%(off,w),flush=True)
