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
print("echo   :",xfer(b"hello myriad-fw"))
big=bytes(range(256))*2
print("echo512:",xfer(big)==big)
def peek(a): return struct.unpack('<I',xfer(b'P\0\0\0'+struct.pack('<I',a))[:4])[0]
def poke(a,v): return struct.unpack('<I',xfer(b'W\0\0\0'+struct.pack('<II',a,v))[:4])[0]
print("peek GSNPSID 0x1200C120 = 0x%08x"%peek(0x1200C120))
print("peek PLL0 status 0x10F00054 = 0x%08x"%peek(0x10F00054))
print("poke scratch CMX 0x701F0000 <- 0xC0FFEE; readback = 0x%x"%(poke(0x701F0000,0xC0FFEE) and peek(0x701F0000)))
try: bulk(0x01,b'R')
except Exception as e: print("reset sent",e)
