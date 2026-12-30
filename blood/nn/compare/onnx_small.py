# A small reader and writer for plain ONNX files, numpy only.
# p4-ok: glue around Python programs (onnxruntime, LiteRT, scikit-image) that make the reference files; the task asks for scripts
#
# "Plain" means: one graph, float32 constants as initializers (raw bytes), node attributes that are numbers or lists of numbers.
# Field numbers: onnx.proto (Apache-2.0, github.com/onnx/onnx).
#
# A model is a dict:
#   ir, opset      numbers
#   name           name of the graph
#   inputs         [(name, shape)]        only the real inputs, not the constants
#   outputs        [(name, shape)]
#   init           {name: numpy array}    the constants, in file order
#   nodes          [dict(op, name, inputs, outputs, attrs)] in running order
#   shapes         {tensor name: shape}   every tensor between the nodes
import struct
import numpy as np

# ---- protobuf: a message is a row of (field number, wire type, value)

def varint(n):
    n &= (1 << 64) - 1
    out = bytearray()
    while n > 127:
        out.append(n & 127 | 128)
        n >>= 7
    out.append(n)
    return bytes(out)

def num(field, n):                      # a whole number
    return varint(field << 3) + varint(n)

def blob(field, data):                  # text, bytes or a message inside the message
    data = data.encode() if isinstance(data, str) else data
    return varint(field << 3 | 2) + varint(len(data)) + data

def read_varint(buf, p):
    n = s = 0
    while True:
        b = buf[p]
        p += 1
        n |= (b & 127) << s
        s += 7
        if b < 128:
            return n, p

def signed(n):
    return n - (1 << 64) if n >> 63 else n

def fields(buf):
    p = 0
    while p < len(buf):
        key, p = read_varint(buf, p)
        kind = key & 7
        if kind == 0:
            v, p = read_varint(buf, p)
            yield key >> 3, kind, signed(v)
            continue
        if kind == 2: size, p = read_varint(buf, p)
        elif kind == 5: size = 4
        elif kind == 1: size = 8
        else: raise ValueError('wire type %d' % kind)
        if p + size > len(buf): raise ValueError('the file is cut short')
        yield key >> 3, kind, buf[p:p + size]
        p += size

def ints(kind, v):                      # a list of whole numbers comes one by one or packed
    if kind == 0:
        return [v]
    out, p = [], 0
    while p < len(v):
        n, p = read_varint(v, p)
        out.append(signed(n))
    return out

# ---- reading

TYPES = {1: '<f4', 6: '<i4', 7: '<i8', 10: '<f2'}

def read_tensor(buf):
    dims, dtype, name, raw, floats, longs = [], 1, '', None, b'', []
    for f, k, v in fields(buf):
        if f == 1: dims += ints(k, v)
        elif f == 2: dtype = v
        elif f == 4: floats += v
        elif f == 7: longs += ints(k, v)
        elif f == 8: name = v.decode()
        elif f == 9: raw = v
        elif f == 13: raise ValueError('the constants are in another file')
    if raw is not None: a = np.frombuffer(raw, TYPES[dtype])
    elif floats: a = np.frombuffer(floats, '<f4')
    else: a = np.array(longs, TYPES[dtype])
    return name, a.reshape(dims)

def read_attr(buf):
    name, kind, one, many = '', 0, {}, []
    for f, k, v in fields(buf):
        if f == 1: name = v.decode()
        elif f == 20: kind = v
        elif f == 2: one[1] = struct.unpack('<f', v)[0]
        elif f == 3: one[2] = v
        elif f == 4: one[3] = v.decode()
        elif f == 5: one[4] = read_tensor(v)[1]
        elif f == 7: many += np.frombuffer(v, '<f4').tolist()
        elif f == 8: many += ints(k, v)
    return name, many if kind in (6, 7) else one[kind]

def read_value(buf):
    name, shape = '', []
    for f, _, v in fields(buf):
        if f == 1: name = v.decode()
        if f != 2: continue
        tensor = next(x for n, _, x in fields(v) if n == 1)
        for dim in [d for n, _, x in fields(tensor) if n == 2 for _, _, d in fields(x)]:
            shape.append(next((x for n, _, x in fields(dim) if n == 1), 0))      # 0 = not a fixed size
    return name, shape

def read(path):
    m = dict(ir=0, opset=0, name='', inputs=[], outputs=[], init={}, nodes=[], shapes={})
    for f, _, v in fields(open(path, 'rb').read()):
        if f == 1: m['ir'] = v
        elif f == 8: m['opset'] = next(x for n, _, x in fields(v) if n == 2)
        elif f == 7: graph = v
    for f, _, v in fields(graph):
        if f == 1:
            n = dict(op='', name='', inputs=[], outputs=[], attrs={})
            for k, _, x in fields(v):
                if k == 1: n['inputs'].append(x.decode())
                elif k == 2: n['outputs'].append(x.decode())
                elif k == 3: n['name'] = x.decode()
                elif k == 4: n['op'] = x.decode()
                elif k == 5: n['attrs'].update([read_attr(x)])
            m['nodes'].append(n)
        elif f == 2: m['name'] = v.decode()
        elif f == 5: m['init'].update([read_tensor(v)])
        elif f == 11: m['inputs'].append(read_value(v))
        elif f == 12: m['outputs'].append(read_value(v))
        elif f == 13: m['shapes'].update([read_value(v)])
    m['inputs'] = [i for i in m['inputs'] if i[0] not in m['init']]     # old files list the constants as inputs too
    return m

# ---- writing

def write_value(name, shape):
    dims = b''.join(blob(1, num(1, d)) for d in shape)
    return blob(1, name) + blob(2, blob(1, num(1, 1) + blob(2, dims)))

def write_attr(name, v):
    if isinstance(v, float): body = varint(2 << 3 | 5) + struct.pack('<f', v) + num(20, 1)
    elif isinstance(v, int): body = num(3, v) + num(20, 2)
    else: body = b''.join(num(8, int(x)) for x in v) + num(20, 7)
    return blob(1, name) + body

def write(path, m):
    g = b''
    for n in m['nodes']:
        g += blob(1, b''.join(blob(1, i) for i in n['inputs']) + b''.join(blob(2, o) for o in n['outputs']) + blob(3, n['name']) +
                  blob(4, n['op']) + b''.join(blob(5, write_attr(k, v)) for k, v in n['attrs'].items()))
    g += blob(2, m['name'])
    for name, a in m['init'].items():
        assert a.dtype == np.float32, name
        g += blob(5, b''.join(num(1, d) for d in a.shape) + num(2, 1) + blob(8, name) + blob(9, a.astype('<f4').tobytes()))
    g += b''.join(blob(11, write_value(*i)) for i in m['inputs'])
    g += b''.join(blob(12, write_value(*o)) for o in m['outputs'])
    g += b''.join(blob(13, write_value(*s)) for s in m['shapes'].items())
    with open(path, 'wb') as f:
        f.write(num(1, m['ir']) + blob(2, 'nets/tools') + blob(7, g) + blob(8, blob(1, '') + num(2, m['opset'])))
