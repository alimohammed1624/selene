"""wire.py CAPTURE SERVER_LOG HTTP_PORT: is what went over the wire really encrypted? Uses the key
only to prove that the packets are what they claim to be, and that no nonce was used twice."""
import collections, math, re, subprocess, sys
from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
cap, log, base = sys.argv[1], open(sys.argv[2]).read(), int(sys.argv[3])
kid, key = re.findall(r'LAB key (-?\d+) 16 ([0-9A-F]{32})', log)[-1]; kid = int(kid) & 0xffffffff; key = bytes.fromhex(key)
P = dict(video=base+9, control=base+10, audio=base+11, setup=base+21)
def rows(filt, *fields):
    out = subprocess.run(['tshark', '-r', cap, '-Y', filt, '-T', 'fields', *sum((['-e', f] for f in fields), [])], capture_output=True, text=True).stdout
    return [l.split('\t') for l in out.splitlines()]
def entropy(d): n = len(d); return -sum(c/n*math.log2(c/n) for c in collections.Counter(d).values()) if n else 0
nonces = []
SPS = re.compile(rb'\x00\x00\x01[\x27\x47\x67]')
def header(d): return d[0] == 0x90 and d[1] == 0 and d[12:16] == bytes(4) and d[26] == 0  # RTP, unused bytes
def gcm(nonce, tag, data, k=key):
    try: plain = AESGCM(k).decrypt(nonce, data + tag, None)
    except InvalidTag: return None
    if k == key: nonces.append((bytes(nonce), bytes(tag) + bytes(data)))
    return plain
print('packets:', {n: len(rows(f'udp.port=={p} || tcp.port=={p}', 'frame.number')) for n, p in P.items()})
# setup
streams = collections.OrderedDict()
for s, src, d in rows(f'tcp.port=={P["setup"]} && tcp.len>0', 'tcp.stream', 'tcp.srcport', 'tcp.payload'): streams.setdefault((s, int(src) == P['setup']), bytearray()).extend(bytes.fromhex(d))
readable = sum(b'RTSP' in d for d in streams.values()); opened = []
for (s, server), d in streams.items():
    if d[0] & 0x80: opened.append(gcm(d[4:8][::-1] + bytes(6) + (b'HR' if server else b'CR'), bytes(d[8:24]), bytes(d[24:])))
print(f'setup: {len(streams)} messages, readable without key {readable}, opened with key {sum(o is not None and b"RTSP" in o for o in opened)}')
# video
v = [bytes.fromhex(d) for d, in rows(f'udp.srcport=={P["video"]} && ip.version==4', 'udp.payload')]
plain = [gcm(d[:12], d[16:32], d[32:]) for d in v]; wrong = sum(gcm(d[:12], d[16:32], d[32:], bytes(16)) is not None for d in v[:200])
sample = b''.join(d[32:] for d in v[:300])
print(f'video: {len(v)} packets, with a readable header {sum(map(header, v))}, H.264 start code + SPS readable in {sum(SPS.search(d if header(d) else d[32:]) is not None for d in v)}, entropy {entropy(sample):.3f} bits/byte')
print(f'       opened with key {sum(p is not None for p in plain)}, with another key {wrong}; inside: RTP header in {sum(p is not None and header(p) for p in plain)}, SPS in {sum(p is not None and SPS.search(p) is not None for p in plain)}')
# audio
a = [bytes.fromhex(d) for d, in rows(f'udp.srcport=={P["audio"]}', 'udp.payload')]; a = [d for d in a if d[1] == 97]; toc = collections.Counter(d[12] for d in a); good = 0; tocs = collections.Counter()
for d in a:
    iv = ((kid + int.from_bytes(d[2:4], 'big')) & 0xffffffff).to_bytes(4, 'big') + bytes(12); c = d[12:]
    if len(c) % 16: continue
    x = Cipher(algorithms.AES(key), modes.CBC(iv)).decryptor().update(c); pad = x[-1]
    if 1 <= pad <= 16 and x.endswith(bytes([pad]) * pad): good += 1; tocs[x[0]] += 1
print(f'sound: {len(a)} packets, {len(toc)} different first bytes on the wire (Opus has 1), opened with key {good}, first byte inside {[hex(t) for t in tocs]}')
# control
kinds = collections.Counter(); outer = collections.Counter(); found = 0
for d, src in rows(f'udp.port=={P["control"]}', 'udp.payload', 'udp.srcport'):
    d = bytes.fromhex(d); i = d.find(b'\1\0', 0)
    while i >= 0:
        n = int.from_bytes(d[i+2:i+4], 'little'); m = d[i+4:i+4+n]
        if 20 < n == len(m):
            p = gcm(m[:4] + bytes(6) + (b'HC' if int(src) == P['control'] else b'CC'), m[4:20], m[20:])
            if p: kinds[hex(int.from_bytes(p[:2], 'little'))] += 1; found += 1
        i = d.find(b'\1\0', i + 1)
print(f'control: {found} encrypted messages opened with key, types {dict(kinds)}')
by = collections.defaultdict(set)
for nonce, message in nonces: by[nonce].add(message)
print(f'nonces: {len(by)} different; {len(nonces) - len(by)} messages were sent again unchanged; nonces used for two different messages: {sum(len(m) > 1 for m in by.values())}')
