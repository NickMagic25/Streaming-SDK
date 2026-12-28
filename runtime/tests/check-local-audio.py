#!/usr/bin/env python3
"""Round-trip libopus multistream packets into the real SDK SDL worker."""
import ctypes as c
import ctypes.util
import os
from pathlib import Path
import runpy
import struct
import sys

run_provider = runpy.run_path(str(Path(__file__).with_name("provider_outputs.py")))["run_provider"]

isolated = (sys.platform in ("linux", "win32") and os.getenv("M7_CORE_SANDBOX") != "off")
print("Testing local audio with", "the shared SDK worker" if isolated else "native core plugins", flush=True)

opus = c.CDLL(str(Path(sys.argv[1]).resolve().with_name("libopus-0.dll"))
              if os.name == "nt" else ctypes.util.find_library("opus"))
opus.opus_multistream_encoder_create.argtypes = [c.c_int]*4+[c.POINTER(c.c_ubyte),c.c_int,c.POINTER(c.c_int)]
opus.opus_multistream_encoder_create.restype = c.c_void_p
opus.opus_multistream_encode.argtypes = [c.c_void_p,c.POINTER(c.c_short),c.c_int,c.POINTER(c.c_ubyte),c.c_int]
opus.opus_multistream_encoder_destroy.argtypes = [c.c_void_p]


def worker(ch, wire, check=False, pcm=False):
    key = "M7_TEST_OUTPUT" if "--variable" in sys.argv else "M7_TEST_REPORT"
    outputs = {key: Path(os.environ[key])} if key in os.environ else {}
    return run_provider([sys.argv[1], "--local-audio-worker", str(ch), *(["--pcm"] if pcm else [])], input=wire,
                        env=dict(os.environ, SDL_AUDIODRIVER="dummy"), outputs=outputs,
                        capture_output=True, timeout=5, check=check)


def variable():
    # Several changes in one real child, including a >8 channel mapping,
    # different packet durations under the same nominal concealment size,
    # and a packet-loss marker after each configuration.
    wire, expected, size = bytearray(), [], 0
    for ch, rate in [(1, 16000), (4, 24000), (12, 48000)]:
        streams = (ch+1)//2
        mapping = (c.c_ubyte * ch)(*range(ch))
        enc = opus.opus_multistream_encoder_create(rate,ch,streams,ch-streams,mapping,2049,c.byref(c.c_int()))
        assert enc
        conceal = rate // 200
        wire += struct.pack("<HIQIBBB", 0xfffb,rate,(1<<ch)-1,conceal,ch,streams,ch-streams)+bytes(mapping)
        try:
            total = 0
            for frames in [rate//100, rate*40//1000, 0]:
                if frames:
                    pcm = (c.c_short * (frames*ch))(*[500]*(frames*ch))
                    out = (c.c_ubyte * 65535)()
                    n = opus.opus_multistream_encode(enc,pcm,frames,out,len(out))
                    assert n > 0
                    wire += struct.pack("<H",n)+bytes(out[:n])
                else:
                    wire += bytes(2)
                total += frames or conceal
                size += (frames or conceal)*ch*2
                expected.append((total,rate))
        finally:
            opus.opus_multistream_encoder_destroy(enc)
    wire += struct.pack("<H", 0xfffc)
    r = worker(2, wire)
    assert r.returncode==0 and r.stdout[0]==2, r.stderr
    for i, (frames, rate) in enumerate(expected):
        samples, stamp, hz, epoch = struct.unpack_from("<QQII",r.stdout,1+i*38)
        assert (samples,hz,epoch)==(frames,rate,1) and stamp
    assert r.stdout[-8:]==struct.pack("<Q",len(expected))
    assert Path(os.environ["M7_TEST_OUTPUT"]).stat().st_size == size
    for rate,mask,samples,indices in [(1,3,240,[0,1]), (48000,7,240,[0,1]),
                                     (48000,3,0,[0,1]), (48000,3,240,[0,2])]:
        config = struct.pack("<HIQIBBB", 0xfffb,rate,mask,samples,2,1,1)+bytes(indices)
        r = worker(2, config+struct.pack("<H",0xfffc))
        assert r.returncode > 0 and b"Opus" in r.stderr, r
    print("Worker renegotiated 1, 4 and 12 channels at 16/24/48 kHz with variable Opus blocks and PLC.")


if "--variable" in sys.argv:
    variable()
    sys.exit(0)

for ch in [2,6,8]:
    streams = (ch+1)//2
    mapping = (c.c_ubyte * 8)(*range(8))
    enc = opus.opus_multistream_encoder_create(48000,ch,streams,ch-streams,mapping,2049,c.byref(c.c_int()))
    assert enc
    try:
        pcm = (c.c_short * (240*ch))(*(800 if (i//ch)%30==0 else 0 for i in range(240*ch)))
        out = (c.c_ubyte * 8192)()
        n = opus.opus_multistream_encode(enc,pcm,240,out,len(out))
        assert n > 0
        pkt = struct.pack('<H',n)+bytes(out[:n]); fmt=struct.pack('<HBBB H',65535,ch,streams,ch-streams,240)+bytes(mapping)
        wire=fmt+pkt+struct.pack('<H',65534)+pkt+struct.pack('<H',65533)+pkt+struct.pack('<H',65532)
        result = worker(ch, wire, check=True)
        if "--reports" in sys.argv:
            assert len(result.stdout)==123 and result.stdout[0]==2
            for i in range(3):
                samples,stamp,rate,epoch,low,high,duration=struct.unpack_from("<QQIIHHH",result.stdout,1+i*38)
                if i==1:
                    assert not any(result.stdout[39:77])
                else:
                    if "--pulse-only" in sys.argv:
                        assert (samples,stamp,rate,epoch)==(0,0,0,0)
                    else:
                        assert stamp and (samples,rate,epoch)==(240 if i==0 else 480,48000,7)
                    expected = (0,0,0) if "--clock-only" in sys.argv else (8,9,25)
                    assert (low,high,duration)==expected
            assert result.stdout[-8:]==struct.pack("<Q",2)
        else:
            assert result.stdout==b'\1'+struct.pack('<Q',2),result.stdout
        if len(sys.argv) == 2 and isolated:
            # Playback hands the device process decoded PCM. It must neither
            # open a second decoder nor trust lengths from the session.
            record = struct.pack("<i", 240) + bytes(pcm)
            packet = struct.pack("<H", len(record)) + record
            result = worker(ch, fmt + packet + struct.pack("<H", 0xfffc), check=True, pcm=True)
            assert result.stdout == b"\1" + struct.pack("<Q", 1), result
            assert b"core.tsuki:" not in result.stderr
            bad = worker(ch, fmt + struct.pack("<HiH", 4, 240, 0xfffc), pcm=True)
            assert bad.returncode > 0 and b"PCM size" in bad.stderr, bad
        print(f'{ch} channels: decoded and submitted two packets, muted one')
    finally:
        opus.opus_multistream_encoder_destroy(enc)
