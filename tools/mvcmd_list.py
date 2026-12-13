import struct,sys
d=open(sys.argv[1],'rb').read(); pos=4; out=[]
while pos<len(d):
    op=d[pos]
    if op==0: pos+=1; continue
    if op==0xa8:
        sl=d[pos+1]|d[pos+2]<<8|d[pos+3]<<16; s=d[pos+4:pos+4+sl-1].split(b'\0')[0].decode(); out.append(('LABEL',s)); pos+=4+sl-1
    elif op==0x9a:
        a,v=struct.unpack_from('<II',d,pos+1); out.append(('W32',hex(a),hex(v))); pos+=9
    elif op==0x8a:
        a,w=struct.unpack_from('<IH',d,pos+1); out.append(('LOAD',hex(a),w*4)); pos+=7+w*4
    elif op==0xba:
        out.append(('CALL_INIT',hex(struct.unpack_from('<I',d,pos+1)[0]))); pos+=5
    elif op==0xa4:
        out.append(('EXEC',hex(struct.unpack_from('<I',d,pos+1)[0]),d[pos+5])); pos+=6
    else:
        out.append(('UNKNOWN',hex(op),pos)); break
prev=None; n=0
for o in out:
    key=(o[0],o[1][:6] if o[0]=='LOAD' else o)
    if o[0]=='LOAD' and prev and prev[0]=='LOAD': n+=1; continue
    if n: print('   ... +%d more LOAD chunks'%n); n=0
    print(o); prev=o
if n: print('   ... +%d more LOAD chunks'%n)
