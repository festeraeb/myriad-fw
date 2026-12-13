#!/usr/bin/env python3
# bulkecho.py : talk to usbmon's bulk monitor (1209:0001, ep 0x01 OUT / 0x81 IN) through usbfs. Run with sudo on the machine the stick is plugged into.
import os,sys,struct,fcntl,ctypes,subprocess,time
def find():
    for d in os.listdir('/sys/bus/usb/devices'):
        p='/sys/bus/usb/devices/'+d
        try:
            if open(p+'/idVendor').read().strip()=='1209' and open(p+'/idProduct').read().strip()=='0001':
                return '/dev/bus/usb/%03d/%03d'%(int(open(p+'/busnum').read()),int(open(p+'/devnum').read()))
        except Exception: pass
fn=find()
if not fn: print("no 1209:0001"); sys.exit(2)
fd=os.open(fn,os.O_RDWR)
IOC_R,IOC_W=2,1
def ioc(d,t,nr,sz): return (d<<30)|(sz<<16)|(ord(t)<<8)|nr
CLAIM=ioc(IOC_R,'U',15,4); BULK=ioc(IOC_R|IOC_W,'U',2,24)
fcntl.ioctl(fd,CLAIM,bytearray(struct.pack('I',0)),True)
def bulk(ep,data=None,n=512,to=2000):
    buf=ctypes.create_string_buffer(data if data is not None else b'\0'*n, n if data is None else len(data))
    arg=bytearray(struct.pack('IIIIQ',ep,len(buf.raw) if data is not None else n,to,0,ctypes.addressof(buf)))
    r=fcntl.ioctl(fd,BULK,arg,True)
    return buf.raw[:r]
def xfer(out):
    bulk(0x01,out); return bulk(0x81,None,512)
CTRL=(3<<30)|(24<<16)|(ord('U')<<8)|0
def peek(a):
    buf=ctypes.create_string_buffer(4)
    arg=bytearray(struct.pack('BBHHHIQ',0xC0,0x50,a&0xffff,a>>16,4,2000,ctypes.addressof(buf)))
    fcntl.ioctl(fd,CTRL,arg,True)
    return struct.unpack('<I',buf.raw)[0]

bulk(0x01,b"hello myriad-fw"); print("OUT sent")
import time; time.sleep(0.5)
names={0:"DEV disconnect",1:"DEV reset",2:"DEV conndone"}
for k in range(0,40):
    v=peek(0x701C1000+4*k)
    ep=(v>>1)&0x1f
    print("ev%02d 0x%08x %s"%(k,v,("DEV type=%d"%((v>>8)&0xf)) if v&1 else "EP%d type=%d status=%d"%(ep,(v>>6)&0xf,(v>>12)&0xf)))
