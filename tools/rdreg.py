#!/usr/bin/env python3
# rdreg.py <addr> [nibbles] [prog.s] : read registers from the stick's machine via the reset-timing channel (see probe/rd/rd.s).
import subprocess,sys,os
HOST=os.environ.get("MYRIAD_HOST","localhost")   # the machine the stick is plugged into
L="/usr/lib/llvm-18/bin/"; D=os.path.dirname(os.path.abspath(__file__))+"/.."
def build(src,defs,out):
    a=[L+"llvm-mc","--triple=sparcel","-filetype=obj"]+["--defsym=%s=%s"%kv for kv in defs.items()]+[src,"-o","/tmp/_rd.o"]
    subprocess.run(a,check=True); subprocess.run([L+"llvm-objcopy","-O","binary","-j",".text","/tmp/_rd.o","/tmp/_rd.bin"],check=True)
    subprocess.run(["python3",D+"/tools/mkmvcmd.py","/tmp/_rd.bin",out],check=True,stdout=subprocess.DEVNULL)
def run(mv):
    subprocess.run(["scp","-q",mv,HOST+":/tmp/probe/_t.mvcmd"],check=True)
    r=subprocess.run(["ssh",HOST,"bash /tmp/probe/timeit.sh /tmp/probe/_t.mvcmd"],capture_output=True,text=True)
    return r.stdout.strip()
OFF=float(os.environ.get("OFF","1.0")); STEP=0.46
def read(addr,n=8,src=None,extra={}):
    v=0;raw=[]
    for i in range(n):
        d=dict(ADDR=addr,NIB=i); d.update(extra); build(src or D+"/probe/rd/rd.s",d,"/tmp/_rd.mvcmd")
        t=run("/tmp/_rd.mvcmd"); raw.append(t)
        try: k=round((float(t)-OFF)/STEP)-1
        except: print("bad run",t,file=sys.stderr); return None,raw
        v|=max(0,min(15,k))<<(4*i)
    return v,raw
if __name__=="__main__":
    v,raw=read(sys.argv[1],int(sys.argv[2]) if len(sys.argv)>2 else 8)
    print(sys.argv[1],"=",("0x%08x"%v) if v is not None else None,[r[:5] for r in raw])
