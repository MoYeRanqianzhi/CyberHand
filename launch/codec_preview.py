"""Measure peaks introduced by the actual distribution codec.

The float dub and the two export sizes share one AAC configuration. Listen
through the codec while mastering, but keep its decoded samples out of the
signal path. A fresh full-bandwidth PCM master drives both final encodes.
"""
import subprocess
from tempfile import TemporaryDirectory
from pathlib import Path

import numpy as np
from scipy import ndimage

from continuity import RATE, CACHE

AAC=["-c:a","aac","-aac_coder","twoloop","-b:a","320k","-ar",str(RATE),
     "-ac","2","-cutoff","20000"]


def decode_mix(data):
    # Use a real MP4 container. Its edit list removes the encoder delay
    # that a raw AAC stream would otherwise add before sample zero.
    base=["ffmpeg","-nostdin","-loglevel","error","-xerror"]
    with TemporaryDirectory(dir=CACHE) as directory:
        file=str(Path(directory)/"listen.m4a")
        subprocess.run([*base,"-f","f32le","-ar",str(RATE),"-ac","2",
                        "-channel_layout","stereo","-i","pipe:0","-t",str(len(data)/RATE),
                        *AAC,file],input=data.astype("<f4",copy=False).tobytes(),check=True)
        decoded=subprocess.check_output([*base,"-i",file,"-f","f32le","pipe:1"])
    # Some decoders return zero padding in the very last partial packet.
    frames=np.frombuffer(decoded,dtype="<f4").reshape(-1,2)
    assert len(data)<=len(frames)<len(data)+1024
    return frames[:len(data)]


def seat_transients(master,linked_peak):
    """Trim only offending transients with a gentle stereo fader ride.

    A brief worst-case envelope and two smoothing passes give the fader a
    raised attack and release about the intersample peak. Aim a little
    under the limit to allow for changes in AAC bit allocation on the
    next iteration. Recheck the entire encode, including the last hit.
    """
    out=master.copy()
    for attempt in range(5):
        peaks=linked_peak(decode_mix(out))
        highest=20*np.log10(float(peaks.max()))
        print("AAC",attempt+1,"dBTP",round(highest,3),
              "at",round(int(peaks.argmax())/RATE,4),flush=True)
        if highest<=-1.18:return out
        bound=10**((-1.47-.13*attempt)/20.)
        attenuation=np.maximum(0.,1.-bound/np.maximum(peaks,1e-6))
        # 25 ms of pre-roll, 45 ms of release. With a total smoothing
        # half-width of 18 ms the peak itself stays on the plateau.
        window=ndimage.maximum_filter1d(attenuation,3361,origin=480)
        for _ in range(2):window=ndimage.uniform_filter1d(window,865)
        print("Local ride",round(float((window>1e-4).sum()/RATE),3),"s",flush=True)
        out*=(1.-window)[:,None]
    raise RuntimeError("Revisit the crest factor before printing this mix")
