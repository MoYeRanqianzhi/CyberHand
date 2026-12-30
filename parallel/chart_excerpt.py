"""Make the 15-second chart sequence easy to review without a long seek.

Both ends are cut points in the finished HD print. Preserve its encoded
pictures. Work from the original stereo master for two short fades so
that the standalone audition neither clicks nor picks up the next beat.
Keep this excerpt in Proof, separate from the actual distribution kits.
"""
from hashlib import sha256
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import av
import numpy as np
import soundfile as sf

from timeline import CACHE,FPS,RATE,REEL,read
from deliver_hands import OUT,LANGS,TITLES,AAC,path,probe
from screen_print import digest,certified

START,STOP=REEL["guide"],REEL["buy"]
COUNT=STOP-START
assert COUNT==15*FPS and RATE%FPS==0
FFMPEG=["ffmpeg","-nostdin","-v","error","-xerror"]


def target(lang):
    return OUT/"Proof"/"Launch"/lang/f"CyberHand-{lang}-chart-15s.mp4"


def frame_digest(file,start):
    """Verify presentation timestamps and actual decoded pixels, not GOP
    positions alone. A keyframe before the intended edit can leave a valid
    looking but shifted MP4. Reject it at the first unexpected timestamp.
    """
    h=sha256()
    with av.open(str(file)) as container:
        v=container.streams.video[0]
        v.cctx.thread_type="AUTO"
        v.cctx.thread_count=5
        container.seek(int(start/(FPS*v.time_base)),stream=v,backward=True,any_frame=False)
        for i,frame in enumerate(container.decode(v)):
            assert frame.pts*frame.time_base*FPS==start+i and not frame.is_corrupt
            assert frame.format.name=="yuv420p" and (frame.width,frame.height)==(1920,1080)
            if i==0:assert frame.key_frame
            h.update(frame.to_ndarray())
            if i+1==COUNT:return h.hexdigest()
    raise ValueError("Short chart excerpt")


def make(lang):
    src=path(lang,1920)
    report=certified(src)
    clip=target(lang)
    clip.parent.mkdir(parents=True,exist_ok=True)
    # Use integer audio sample indices so that a fractional-second in
    # point cannot shift the landing of the chart or the lighting hit.
    track=CACHE/"sound"/f"master-{lang}.wav"
    samples,sr=sf.read(track,start=START*RATE//FPS,stop=STOP*RATE//FPS,dtype="float32")
    assert sr==RATE and samples.shape==(15*RATE,2)
    for n,edge in ((int(.035*RATE),samples),(int(.31*RATE),samples[::-1])):
        edge[:n]*=np.sin(np.linspace(0,np.pi*.5,n,dtype=np.float32))[:,None]**2
    with TemporaryDirectory(dir=CACHE) as temp:
        video=Path(temp)/"pictures.mp4"
        mux=Path(temp)/"excerpt.mp4"
        # Limit pictures in a separate pass. A -frames:v limit in the
        # final mux can end audio early when the encoder reorders frames.
        subprocess.run([*FFMPEG,"-ss",f"{START/FPS:.9f}","-i",str(src),"-map","0:v:0",
                        "-c:v","copy","-frames:v",str(COUNT),str(video)],check=True)
        subprocess.run([*FFMPEG,"-i",str(video),"-f","f32le","-ar",str(RATE),"-ac","2",
                        "-channel_layout","stereo","-i","pipe:0","-map","0:v:0","-map","1:a:0",
                        "-map_metadata","-1","-c:v","copy",*AAC,"-metadata","title="+TITLES[lang],
                        "-metadata:s:v:0","language="+LANGS[lang],"-metadata:s:a:0","language="+LANGS[lang],
                        "-movflags","+faststart+write_colr",str(mux)],input=samples.tobytes(),check=True)
        probe(mux,COUNT,1920,lang)
        pixels=frame_digest(mux,0)
        assert pixels==frame_digest(src,START)
        audio=subprocess.check_output([*FFMPEG,"-i",str(mux),"-vn","-f","f32le","pipe:1"])
        decoded=np.frombuffer(audio,dtype="<f4").reshape(-1,2)
        assert len(samples)<=len(decoded)<len(samples)+1024
        corr=float(np.corrcoef(decoded[:len(samples)].ravel(),samples.ravel())[0,1])
        assert corr>.98 and np.isfinite(decoded).all() and np.max(np.abs(decoded))<1
        mux.replace(clip)
    result=dict(source=src.name,source_sha256=report["sha256"],master_sha256=digest(track),
                file=clip.name,sha256=digest(clip),start=START,frames=COUNT,
                decoded_yuv_sha256=pixels,audio_corr=round(corr,7))
    (CACHE/(clip.stem+".json")).write_text(json.dumps(result,indent=2),encoding="utf-8")
    print(clip.name,clip.stat().st_size,"bytes,",COUNT,"matching frames,",corr,flush=True)


def confirmed_clip(lang):
    """Bind the short review file to this export and the current master."""
    clip=target(lang)
    record=read(CACHE/(clip.stem+".json"))
    src=path(lang,1920)
    assert record["source"]==src.name and record["source_sha256"]==digest(src)
    assert record["master_sha256"]==digest(CACHE/"sound"/f"master-{lang}.wav")
    assert record["file"]==clip.name and record["sha256"]==digest(clip)
    assert (record["start"],record["frames"])==(START,COUNT) and record["audio_corr"]>.98
    return clip,record


if __name__=="__main__":
    for language in ("zh","en"):make(language)
