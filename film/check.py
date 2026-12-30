"""Decode each delivery all the way through, then build review plates.

FFprobe metadata alone can look healthy even if a frame is missing or a
tail is corrupt. Check the actual presentation clock and decode the AAC
mix separately. The change trace is a review aid, not a verdict on an
intentional cut or a few held frames in a title.
"""
import argparse
from fractions import Fraction
import json
from pathlib import Path
import re
import subprocess

import av
import numpy as np
from PIL import Image, ImageDraw

from reels import CACHE, OUT, END, FPS, WALL, font, DEVELOP, RELEASE

KEYS = [0.63,4.98,8.58,11.06,13.62,16.08,18.95,19.78,24.,28.45,30.42,31.74,
        34.59,38.27,DEVELOP+1.59,DEVELOP+4.78,DEVELOP+8.42,RELEASE+1.04,
        WALL+.69,WALL+2.62,WALL+5.30,WALL+8.15,WALL+9.78,WALL+11.14,
        WALL+12.09,WALL+13.19,WALL+14.28,WALL+15.07,WALL+16.52,END-.32]


def probe(path):
    result=subprocess.run(["ffprobe","-v","error","-of","json","-show_streams",str(path)],
                          check=True,capture_output=True)
    streams={s["codec_type"]:s for s in json.loads(result.stdout)["streams"]}
    v,a=streams["video"],streams["audio"]
    if (v["codec_name"],v["width"],v["height"]) not in [
            ("h264",3840,2160),("h264",1920,1080)]:
        raise ValueError(v)
    if any(v.get(key)!="bt709" for key in ("color_space","color_transfer","color_primaries")):
        raise ValueError("Missing Rec.709 tag")
    if v["pix_fmt"]!="yuv420p" or v["color_range"]!="tv":
        raise ValueError("Unexpected pixel format or range")
    if (a["codec_name"],a["channels"],a["sample_rate"])!=("aac",2,"48000"):
        raise ValueError(a)
    if Fraction(v["avg_frame_rate"])!=FPS or int(v["nb_frames"])!=round(END*FPS):
        raise ValueError("Frame rate or count")
    for stream in (v,a):
        if abs(float(stream["duration"])-END)>.022 or abs(float(stream["start_time"]))>.00001:
            raise ValueError("Timeline mismatch")
    return dict(width=v["width"],height=v["height"],seconds=float(v["duration"]),
                audio_seconds=float(a["duration"]),bytes=path.stat().st_size)


def measure(path):
    cmd=["ffmpeg","-hide_banner","-nostats","-xerror","-i",str(path),
         "-map","0:a:0","-af","ebur128=peak=true","-f","null","-"]
    log=subprocess.run(cmd,check=True,capture_output=True).stderr.decode("utf-8","replace")
    summary=log.rsplit("Summary:",1)[-1]
    def field(key):
        return float(re.search(r"\b"+key+r":\s+(-?[\d.]+)",summary).group(1))
    levels={"LUFS":field("I"),"LRA":field("LRA"),"dBTP":field("Peak")}
    if levels["dBTP"]>-.7 or abs(levels["LUFS"]+14)>1:
        raise ValueError(levels)
    return levels


def picture(path):
    chosen={round(t*FPS):i for i,t in enumerate(KEYS)}
    images=[]
    last=None
    deltas=[]
    dim=[]
    with av.open(str(path)) as src:
        st=src.streams.video[0]
        st.cctx.thread_count=6
        st.cctx.thread_type="AUTO"
        for n,frame in enumerate(src.decode(st)):
            if frame.pts*frame.time_base!=Fraction(n,FPS):
                raise ValueError(f"Bad clock at {n}")
            if frame.is_corrupt:
                raise ValueError(f"Corrupt frame {n}")
            # Sample the actual decoded Rec.709 luma plane, skipping line
            # padding. No colour conversion is needed for the cut trace.
            luma=frame.planes[0]
            pixels=np.ndarray((frame.height,frame.width),np.uint8,buffer=luma,
                              strides=(luma.line_size,1))
            field=pixels[::frame.height//108,::frame.width//192].astype(np.int16)
            if field.max()<34 or field.std()<1.:
                dim.append(n)
            if last is not None:
                deltas.append(float(np.mean(np.abs(field-last))))
            last=field
            if n in chosen:
                photo=frame.reformat(960,540,format="rgb24",src_colorspace="ITU709").to_image()
                images.append((n,photo))
    if n+1!=round(FPS*END) or len(images)!=len(KEYS):
        raise ValueError("Partial movie")
    # A long unlit gap is a hard failure. A flash is flagged in the
    # report for manual review, since some cuts deliberately leave dark.
    longest=longest_here=0
    prev=-2
    for j in dim:
        longest_here=longest_here+1 if prev+1==j else 1
        longest=max(longest,longest_here)
        prev=j
    if longest>4:
        raise ValueError(f"Dark gap of {longest} frames")
    values=np.asarray(deltas)
    largest=sorted(range(len(values)),key=lambda i:values[i],reverse=True)[:12]
    np.save(CACHE/(path.stem+"-deltas.npy"),values)
    for page in range(2):
        proof=Image.new("RGB",(3*548,5*338),"#090f18")
        draw=ImageDraw.Draw(proof)
        face=font("en",16,500)
        for j,(num,image) in enumerate(images[page*15:(page+1)*15]):
            x,y=548*(j%3)+4,338*(j//3)+4
            proof.paste(image.resize((540,304),Image.Resampling.LANCZOS),(x,y))
            draw.text((x+6,y+307),f"{num//3600:02d}:{num//60%60:02d}.{num%60:02d}f",
                      "#aec4e1",font=face)
        proof.save(CACHE/(path.stem+f"-sheet{page+1}.jpg"),quality=94)
    if path.name.endswith("-1080p.mp4"):
        # A compact, shareable contact sheet from the encoded film itself.
        cover=Image.new("RGB",(1920,4*353+118),"#080f17")
        draw=ImageDraw.Draw(cover)
        draw.text((45,24),"CyberHand",font=font("brand",55,710),fill="#f6f9ff")
        draw.text((1870,55),"周五，准时开场     /     概念样片     01:11.25",
                  font=font("zh",33,510),fill="#cfdeed",anchor="rm")
        for i,j in enumerate([1,4,6,8,10,12,14,16,17,19,24,29]):
            x,y=36+621*(i%3),110+352*(i//3)
            cover.paste(images[j][1].resize((607,341),Image.Resampling.LANCZOS),(x,y))
        cover.save(OUT/"CyberHand-Concept-review.jpg",quality=96,subsampling=0)
        images[24][1].save(OUT/"CyberHand-Concept-pointer.jpg",quality=97,subsampling=0)
    return dict(decoded=n+1,dim_frames=dim,major_changes=[
        [round((i+1)/FPS,4),round(float(values[i]),2)] for i in largest])


def verify(path):
    print("Inspecting",path.name,flush=True)
    data={**probe(path),**measure(path),**picture(path)}
    print(json.dumps(data,ensure_ascii=False),flush=True)
    (CACHE/(path.stem+"-check.json")).write_text(
        json.dumps(data,indent=2)+"\n",encoding="utf-8")
    return data


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("files",nargs="*",type=Path)
    opts=p.parse_args()
    verify_list=opts.files or [OUT/f"CyberHand-Concept-zh-{size}.mp4"
                               for size in ("1080p","4K")]
    for film in verify_list:
        verify(film)
