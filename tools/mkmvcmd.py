# mkmvcmd.py code.bin out.mvcmd [load_addr]  -> minimal MA2x boot stream: label, the two 0x20fc writes, load, exec
import struct,sys
code=open(sys.argv[1],'rb').read(); addr=int(sys.argv[3],0) if len(sys.argv)>3 else 0x70180000
code+=b'\0'*((-len(code))%4)
def label(s):
    b=s.encode()+b'\0'; n=len(b)+1; return bytes([0xa8,n&0xff,(n>>8)&0xff,(n>>16)&0xff])+b
out=bytearray(b'MA2x')
out+=label('cesarops-probe.elf')
for a in (0x20fc0028,0x20fc0030): out+=bytes([0x9a])+struct.pack('<II',a,0x11111111)
out+=label('.text')
while (len(out)+7)%4: out+=b'\0'
out+=bytes([0x8a])+struct.pack('<IH',addr,len(code)//4)+code
out+=bytes([0xa4])+struct.pack('<IB',addr,0)
open(sys.argv[2],'wb').write(out); print(sys.argv[2],len(out),'bytes')
