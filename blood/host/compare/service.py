#!/usr/bin/env python3
"""service.py RUST BLOOD FOLDER : the same requests to both services (host:port); all answers but the times must be the same.
FOLDER has pictures (*.png), and the services the networks tiny, digits and person. RUST is `movidius-rust daemon`, which may run its
networks in the model of the chip; BLOOD is `shave12 serve`, with a stick or with the stand-in."""
import concurrent.futures, glob, json, re, socket, struct, subprocess, sys, time

A, B, FOLDER = sys.argv[1:4]
def talk(to, pieces, wait=60):
    """Sends the pieces, each after its pause, and reads until the end."""
    host, port = to.split(":")
    s = socket.create_connection((host, int(port)), 5); s.settimeout(wait)
    try:
        for p in pieces:
            if isinstance(p, float): time.sleep(p)
            else: s.sendall(p)
    except OSError: pass                      # it may have answered and closed already
    got = b""
    try:
        while True:
            b = s.recv(65536)
            if not b: break
            got += b
    except OSError as e: got += f"<{type(e).__name__}>".encode()
    s.close()
    return got
def plain(b):
    """The answer without what may differ: times, the mark of the model, the size of the chunks that follows from both."""
    head, _, body = b.partition(b"\r\n\r\n")
    if head.startswith(b"HTTP/1.1 100"): h, _, body = body.partition(b"\r\n\r\n"); head += b"\n" + h
    text = body.decode("utf8", "replace")
    if b"chunked" in head: text = re.sub(r"(^|\r\n)[0-9a-f]+\r\n", "\n", text)
    text = re.sub(r'"call_ms":[0-9.]+', '"call_ms":T', text).replace(',"model":true', "").replace("\r", "")
    text = re.sub(r"\n+", "\n", text)
    return re.sub(r"Content-Length: \d+\r\n", "", head.decode()), text
def post(path, body, *lines, length=True):
    head = [f"POST {path} HTTP/1.1", "Host: x", *lines] + ([f"Content-Length: {len(body)}"] if length else [])
    return ["\r\n".join(head).encode() + b"\r\n\r\n", body]
def chunked(path, body, sizes, *lines):
    out = post(path, b"", "Transfer-Encoding: chunked", *lines, length=False)[:1]; k = i = 0
    while i < len(body):
        n = sizes[k % len(sizes)]; c = body[i:i + n]; i += n; k += 1
        out.append(b"%x\r\n" % len(c) + c + b"\r\n")
    return out + [b"0\r\n\r\n"]
def ppm(w, h, seed): return b"P6\n%d %d\n255\n" % (w, h) + bytes((x * seed + x // 7 * 13) & 255 for x in range(3 * w * h))
def things(w, h):
    """A black picture with something red and something blue."""
    red = lambda x, y: w // 8 < x < w // 2 and h // 8 < y < h // 2
    blue = lambda x, y: 5 * w // 8 < x < 7 * w // 8 and h // 2 < y < 7 * h // 8
    return b"P6\n%d %d\n255\n" % (w, h) + b"".join(b"\xff\0\0" if red(x, y) else b"\0\0\xff" if blue(x, y) else b"\0\0\0" for y in range(h) for x in range(w))
def file_of(p, kind): return subprocess.run(["ffmpeg", "-v", "error", "-f", "image2pipe", "-c:v", "ppm", "-i", "-", "-f", "image2pipe", "-c:v", kind, "-q:v", "2", "-"], input=p, stdout=subprocess.PIPE, check=True).stdout
def turned(jpeg, n):
    """The same file, saying that it was taken with the camera on its side."""
    exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0" + bytes([n]) + b"\0\0\0\0\0\0"
    return jpeg[:2] + b"\xff\xe1" + struct.pack(">H", len(exif) + 2) + exif + jpeg[2:]

png = [open(f, "rb").read() for f in sorted(glob.glob(FOLDER + "/*.png"))[:8]]
three = ppm(64, 48, 3) + things(310, 177) + things(200, 320)
jpeg = file_of(things(300, 200), "mjpeg")
framed = b"".join(struct.pack("<I", len(p)) + p for p in png[:3])
ppm_type = "Content-Type: image/x-portable-pixmap"
cases = {
    "a png": post("/v1/infer?graph=tiny", png[0]), "a ppm by its type": post("/v1/infer?graph=person", ppm(100, 90, 7), ppm_type),
    "a ppm as a file": post("/v1/infer?graph=digits", ppm(28, 28, 9)), "name with ending": post("/v1/infer?graph=digits.shvn", ppm(28, 28, 9)),
    "three ppm": post("/v1/stream?graph=tiny&format=ppm", three), "three files": post("/v1/stream?graph=tiny", framed),
    "chunks of 1 to 1000": chunked("/v1/stream?graph=tiny&format=ppm", three, [1, 1000, 3, 17]), "one chunk": chunked("/v1/infer?graph=tiny", png[1], [1 << 24]),
    "expect": post("/v1/infer?graph=tiny", png[2], "Expect: 100-continue"), "pause of 5 s": (lambda p: [p[0], p[1][:9300], 5.0, p[1][9300:]])(post("/v1/stream?graph=tiny&format=ppm", three)),
    "head in drops": [bytes([c]) for c in b"POST /v1/infer?graph=digits HTTP/1.1\r\nContent-Length: 2365\r\n\r\n"] + [ppm(28, 28, 9)],
    "PUT": [post("/v1/infer?graph=digits", b"")[0].replace(b"POST", b"PUT").replace(b"Length: 0", b"Length: 2365"), ppm(28, 28, 9)],
    "no body": post("/v1/infer?graph=tiny", b""), "no graph": post("/v1/infer", png[0]), "unknown graph": post("/v1/infer?graph=../../etc/passwd", png[0]),
    "f32": post("/v1/stream?graph=tiny&format=f32", b"1234"), "binary": post("/v1/stream?graph=tiny&format=ppm&out=f32", three),
    "second picture broken": post("/v1/stream?graph=tiny&format=ppm", ppm(20, 20, 3) + b"P5 1 1 255\nx"),
    "second picture cut": post("/v1/stream?graph=tiny&format=ppm", ppm(20, 20, 3) + ppm(20, 20, 3)[:-5]),
    "bad chunk": post("/v1/infer?graph=tiny", b"", "Transfer-Encoding: chunked", length=False)[:1] + [b"zz\r\nabc"],
    "red and blue": post("/v1/infer?graph=tiny", file_of(things(640, 480), "png")), "jpeg": post("/v1/infer?graph=tiny", jpeg),
    **{f"jpeg turned {n}": post("/v1/infer?graph=tiny", turned(jpeg, n)) for n in range(2, 9)},
    "png cut": post("/v1/infer?graph=tiny", png[0][:300]), "gif": post("/v1/infer?graph=tiny", b"GIF89a" + bytes(50)),
    "too long": post("/v1/stream?graph=tiny", struct.pack("<I", 1 << 30) + b"x"),
}
bad = 0
for name, request in cases.items():
    with concurrent.futures.ThreadPoolExecutor(2) as pool: a, b = (plain(r) for r in pool.map(lambda t: talk(t, request), (A, B)))
    a, b = ((h, re.sub("decode image: [^\"]*", "decode image", t).replace(", or graph_bytes=N with the compiled graph first in the body", "")) for h, t in (a, b))
    # two decoders of jpeg may round a pixel differently: there the last digit of a score may be another
    scores = [[float(x) for x in re.findall(r'"score":([0-9.]+)', t[1])] for t in (a, b)]
    if "jpeg" in name and len(scores[0]) == len(scores[1]) and all(abs(x - y) < 0.0025 for x, y in zip(*scores)): a, b = ((h, re.sub(r'"score":[0-9.]+', '"score":S', t)) for h, t in (a, b))
    same = a == b
    bad += not same
    print("same     " if same else "DIFFERENT", name, "" if same else f"\n  rust  {a}\n  blood {b}", "|", b[0].split("\r")[0][9:12], b[1].strip()[:150].replace("\n", " ") if same else "")
print("models", json.loads(talk(B, [b"GET /v1/models HTTP/1.1\r\n\r\n"]).split(b"\r\n\r\n")[1])["data"] == json.loads(talk(A, [b"GET /v1/models HTTP/1.1\r\n\r\n"]).split(b"\r\n\r\n")[1])["data"])

# only the service in Blood: others are served while one has the stick
s = socket.create_connection((B.split(":")[0], int(B.split(":")[1]))); p = ppm(20, 20, 3)
s.sendall(b"POST /v1/stream?graph=tiny&format=ppm HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % (2 * len(p)) + p); s.recv(1000)
t = time.time(); health = talk(B, [b"GET /health HTTP/1.1\r\n\r\n"]); waited = talk(B, post("/v1/infer?graph=tiny&wait=1", png[0]))
print("health during a stream:", b'"busy"' in health, f"after {time.time() - t:.2f} s with the second one refused:", b" 503 " in waited[:20])
s.close(); t = time.time(); r = plain(talk(B, post("/v1/infer?graph=tiny", png[0])))
print("after a client that left in the middle:", '"found"' in r[1], f"{time.time() - t:.2f} s")
with concurrent.futures.ThreadPoolExecutor(6) as pool: many = [plain(r) for r in pool.map(lambda k: talk(B, post("/v1/infer?graph=" + ("tiny", "digits")[k % 2], ppm(28, 28, 9))), range(6))]
print("six at once for two networks:", len({m[1].split('"found"')[1] for m in many}) == 2)
sys.exit(bad > 0)
