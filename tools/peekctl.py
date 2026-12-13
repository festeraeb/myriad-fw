#!/usr/bin/env python3
# peekctl.py addr [addr...] : read 32-bit words from the running usbmon over control transfers (vendor request 0x50). Run with sudo on the machine the stick is plugged into.
import os,sys,struct,fcntl,ctypes
def find():
    for d in os.listdir('/sys/bus/usb/devices'):
        p='/sys/bus/usb/devices/'+d
        try:
            if open(p+'/idVendor').read().strip()=='1209' and open(p+'/idProduct').read().strip()=='0001':
                return '/dev/bus/usb/%03d/%03d'%(int(open(p+'/busnum').read()),int(open(p+'/devnum').read()))
        except Exception: pass
fn=find(); fd=os.open(fn,os.O_RDWR)
CTRL=(3<<30)|(24<<16)|(ord('U')<<8)|0
def peek(a):
    buf=ctypes.create_string_buffer(4)
    arg=bytearray(struct.pack('BBHHHIQ',0xC0,0x50,a&0xffff,a>>16,4,2000,ctypes.addressof(buf)))
    fcntl.ioctl(fd,CTRL,arg,True)
    return struct.unpack('<I',buf.raw)[0]
for a in sys.argv[1:]:
    a=int(a,0); print("0x%08x = 0x%08x"%(a,peek(a)))
