"""Measure every frame in the MP4s, independently of the print pass.

1. PyAV decodes in presentation order. Verify PTS, corruption flags, the
   count, head and tail, and record unusually still or abrupt passages.
2. FFmpeg decodes again under -xerror and compares with the corresponding
   negative after identical scaling, range and chroma conversion.
3. Decode the actual AAC track. Check levels and sample alignment against
   both PCM masters. A language mix-up can leave visual metadata intact.

Frame IDs in the technical log are zero-based, matching the camera.
"""
from argparse import ArgumentParser
from hashlib import sha256, file_digest
import json
import math
import re
import subprocess
import time

import av
import cv2
import numpy as np
import soundfile as sf

from timeline import CACHE,FPS,FRAMES,RATE,REELS as PARTS,read
from deliver_hands import path,probe,NAMES,STAGE,TEST,video_filter,strip,REELS

REPORT=CACHE/"inspection"
FFMPEG=["ffmpeg","-nostdin","-hide_banner","-xerror","-nostats"]


def digest(file):
    with file.open("rb") as f:
        return file_digest(f,"sha256").hexdigest()


def reel_stats(values):
    """Report the weakest frame explicitly as well as averages. Local
    losses in a close-up can get lost in a single whole-program average.
    """
    return {name:dict(mean=round(float(values[lo:hi].mean()),7),
                      minimum=round(float(values[lo:hi].min()),7),
                      frame=lo+int(values[lo:hi].argmin()))
            for name,(lo,hi) in PARTS.items()}


def compare(file,lang,width,bench,folder):
    count=len(TEST) if bench else FRAMES
    source=strip(lang) if bench else REELS/lang
    graph=(f"[0:v]{video_filter(width)},split=2[s][p];[1:v]split=2[ss][ps];"
           "[ss][s]ssim=stats_file=ssim.txt:shortest=1:repeatlast=0[sout];"
           "[ps][p]psnr=stats_file=psnr.txt:shortest=1:repeatlast=0[pout]")
    cmd=[*FFMPEG,"-v","error","-filter_complex_threads","6",
         "-framerate",str(FPS),"-threads","7","-start_number","0",
         "-i",str(source/"%05d.png"),"-threads","6","-i",str(file),
         "-filter_complex",graph,"-map","[sout]","-map","[pout]","-an","-f","null","-"]
    subprocess.run(cmd,cwd=folder,check=True)
    s=(folder/"ssim.txt").read_text()
    p=(folder/"psnr.txt").read_text()
    y=np.fromiter(map(float,re.findall(r" Y:([\d.]+)",s)),np.float64)
    mse=np.fromiter(map(float,re.findall(r" mse_y:([\d.]+)",p)),np.float64)
    assert len(y)==len(mse)==count,(len(y),len(mse),count)
    values=dict(ssim_y=round(float(y.mean()),7),minimum=round(float(y.min()),7),
                psnr_y=round(10.*math.log10(255**2/mse.mean()),3),
                minimum_frame=int(y.argmin()))
    print("Compression",values,flush=True)
    if not bench:
        values["reels"]=reel_stats(y)
        values["readings"]={str(n):float(y[n]) for n in
           (184,604,704,1062,1199,1550,1784,2182,2440,2647,2998,3500,3628,
            3911,4216,4549,4751,5509,5905,6001,6545,7201)}
    # These are guards for the current negative and print presets. A
    # lower score requires investigation, especially a single outlier
    # from the wrong language or a one-frame shift in a moving passage.
    if y.mean()<.985 or y.min()<.90:
        raise ValueError(("Check registration and compression",values))
    return values


def inspect_video(file,width,count,folder):
    start=time.monotonic()
    previous=None
    table=np.zeros((count,6),dtype=np.float64)
    first=last=None
    keys=[]
    with av.open(str(file)) as container:
        stream=container.streams.video[0]
        stream.cctx.thread_type="AUTO"
        stream.cctx.thread_count=7
        # Sample a 320 x 180 map of local averages while the decoder
        # retains the source frame at full density for the range check.
        for n,picture in enumerate(container.decode(stream)):
            assert n<count and picture.pts*picture.time_base*FPS==n,(n,picture.pts)
            assert not picture.is_corrupt and picture.format.name=="yuv420p",n
            assert (picture.width,picture.height)==(width,width*9//16)
            if picture.key_frame:keys.append(n)
            plane=picture.planes[0]
            luma=np.ndarray((plane.height,plane.line_size),np.uint8,buffer=plane)[:,:width]
            low,high,_,_=cv2.minMaxLoc(luma)
            preview=cv2.resize(luma,(320,180),interpolation=cv2.INTER_AREA)
            delta=0. if previous is None else cv2.norm(preview,previous,cv2.NORM_L1)/preview.size
            mean,dev=cv2.meanStdDev(preview)
            table[n]=n,low,high,mean[0,0],dev[0,0],delta
            assert high>58 and mean[0,0]>32,("black frame",n)
            if n in (0,count-1):
                value=sha256(picture.to_ndarray().tobytes()).hexdigest()
                if n==0:first=value
                else:last=value
            previous=preview
            if (n+1)%1800==0 or n==count-1:
                print("Decoded",n+1,"of",count,round(time.monotonic()-start,1),"s",flush=True)
    assert n+1==count and first and last and first!=last
    assert not (table[:,4]<1.).any(), "Unexpected monochrome frame"
    assert keys[0]==0 and max(np.diff(keys+[count]))<=120
    np.savetxt(folder/"motion.csv",table,fmt=["%d","%d","%d","%.4f","%.4f","%.6f"],
               delimiter=",",header="frame,minimum,maximum,mean,stdev,change",comments="")
    # Button holds, the breath before the reveal, and explicit cuts are
    # intentional. Flag stretches for an editorial check, not removal.
    delta=table[:,5]
    quiet=delta<.018
    quiet[0]=False
    edges=np.flatnonzero(np.diff(quiet.astype(np.int8),prepend=0,append=0))
    holds=[[int(lo-1),int(hi-1)] for lo,hi in edges.reshape(-1,2) if hi-lo>=18]
    jumps=[[int(i),round(float(delta[i]),2)] for i in np.argsort(-delta)[:20]]
    stats=dict(frames=count,head=first,tail=last,keyframes=len(keys),holds=holds,
               jumps=jumps,mean_range=[round(float(x),2) for x in
                     (table[:,3].min(),table[:,3].max())],
               uniform=np.where(table[:,4]<1.)[0].tolist())
    print("Motion",len(holds),"holds",stats["mean_range"],"largest",jumps[:4],flush=True)
    return stats

def measure(file,lang,count,bench):
    cmd=[*FFMPEG,"-v","info","-i",str(file),"-map","0:a:0","-vn",
         "-af","ebur128=peak=true:framelog=verbose","-f","f32le","pipe:1"]
    process=subprocess.run(cmd,capture_output=True,check=True)
    log=process.stderr.decode("utf-8",errors="replace").split("Summary:")[-1]
    data=np.frombuffer(process.stdout,dtype="<f4").reshape(-1,2)
    size=count*RATE//FPS
    # An AAC decoder can deliver up to a packet of end padding beyond
    # the MP4 track's exact duration. Do not let that affect alignment.
    assert size<=len(data)<size+1024,(size,len(data))
    data=data[:size]
    assert np.isfinite(data).all()
    def number(unit):
        return float(re.search(r"\b"+unit+r":\s+([-.\d]+)",log).group(1))
    loudness,span,peak=number("I"),number("LRA"),number("Peak")
    def master(code):
        original,sr=sf.read(CACHE/"sound"/f"master-{code}.wav",frames=size,dtype="float32")
        assert sr==RATE and data.shape==original.shape
        return original
    def energy(x):
        return np.sum(x*x,dtype=np.float64)
    ref=master(lang)
    err=energy(data-ref)
    other=energy(data-master("zh" if lang=="en" else "en"))
    corr=energy(data+ref)-err
    corr/=4*math.sqrt(energy(data)*energy(ref))
    # Look at every 1/5 second of the layback. The first and last
    # musical decays are compared with the actual master at that instant.
    def blocks(x):
        # This cut ends 3,200 samples into a measurement block. Preserve
        # the true length of the final decay rather than padding with zeros.
        i=np.arange(0,len(x),RATE//5)
        power=np.add.reduceat((x*x).mean(axis=1),i,dtype=np.float64)
        return 10.*np.log10(power/np.diff(np.r_[i,len(x)])+1e-12)
    loss=blocks(data)-blocks(ref)
    errors=loss[blocks(ref)>-65]
    levels=dict(lufs=loudness,lra=span,dbtp=peak,samples=size,corr=round(float(corr),7),
                mismatch_ratio=round(float(other/err),4),
                largest_window_loss=round(float(errors.min()),3),
                pcm_sha256=sha256(process.stdout).hexdigest())
    print("Sound",{k:v for k,v in levels.items() if k!="pcm_sha256"},flush=True)
    if not bench:
        assert -15.0<=loudness<=-13.5 and peak<=-1.0 and span>=7.,levels
        assert corr>.98 and other>err and errors.min()>-2.,levels
    return levels


def inspect(lang,width,bench):
    file=STAGE/f"bench-{lang}-{width}-print.mp4" if bench else path(lang,width)
    folder=REPORT/file.stem
    folder.mkdir(parents=True,exist_ok=True)
    count=len(TEST) if bench else FRAMES
    start=time.monotonic()
    print("Screening",file.name,flush=True)
    first=(file.stat().st_size,file.stat().st_mtime_ns)
    info=probe(file,count,width,lang)
    cv2.setNumThreads(2)
    report=dict(file=file.name,lang=lang,size=first[0],sha256=digest(file),
                bit_rate=int(info["format"]["bit_rate"]),width=width)
    report["audio"]=measure(file,lang,count,bench)
    report["video"]=inspect_video(file,width,count,folder)
    report["comparison"]=compare(file,lang,width,bench,folder)
    assert first==(file.stat().st_size,file.stat().st_mtime_ns)
    report["elapsed"]=round(time.monotonic()-start,1)
    work=folder/"work.json"
    work.write_text(json.dumps(report,indent=2,ensure_ascii=False),encoding="utf-8")
    work.replace(folder/"report.json")
    print("Checked",file.name,report["elapsed"],"s",flush=True)
    return report


def certified(file):
    record=read(REPORT/file.stem/"report.json")
    assert record["file"]==file.name and record["video"]["frames"]==FRAMES
    assert record["sha256"]==digest(file)
    return record


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("lang",choices=["zh","en","both"])
    p.add_argument("--width",type=int,choices=list(NAMES))
    p.add_argument("--bench",action="store_true")
    a=p.parse_args()
    for l in (["zh","en"] if a.lang=="both" else [a.lang]):
        results=[inspect(l,w,a.bench) for w in ([a.width] if a.width else NAMES)]
        assert len({s["audio"]["pcm_sha256"] for s in results})==1
