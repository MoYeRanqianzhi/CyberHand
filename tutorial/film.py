"""Render one language, a chapter, or a single shot. No display is required."""
from argparse import ArgumentParser
from contextlib import contextmanager
from fractions import Fraction
from pathlib import Path
import itertools
import time

import av
import numpy as np
import skia as sk

from art import paper, paint, step, PAPER
from course import LANG, RELEASE
from timeline import RATE, cut
from mix import mix
import providers
import stage


def expose(c,s):
    kind,op=s.row["shot"].split(":")
    if kind=="open" and op=="title":
        stage.hero(c,s)
    elif kind=="finish" and op=="out":
        stage.hero(c,s,closing=True)
    else:
        stage.wall(c,s)
        # Center the working area between the top and the subtitles.
        # Keep the transformation off the optical backdrop and captions.
        c.save()
        c.translate(960.,480.)
        c.scale(1.023,1.023)
        c.translate(-960.,-535.)
        if kind=="inputs":
            providers.inputs(c,s,op)
        elif kind=="tray":
            import tray
            tray.draw(c,s,op)
        elif kind=="files":
            import files
            files.draw(c,s,op)
        elif kind=="go":
            providers.go(c,s,op)
        elif kind=="open" or kind=="manual":
            import opening
            opening.draw(c,s,op)
        elif kind in ("setup","finish","local"):
            import lab
            lab.draw(c,s,kind,op)
        else:
            providers.show(c,s,kind,op)
        c.restore()


def draw(c,cue,previous=None,subtitles=True):
    # Transitions belong between chapters. Never ghost an old model ID
    # over the new one while typing into the same focused field.
    c.save()
    expose(c,cue)
    # 'previous' is an immutable image of the preceding chapter, passed
    # only for the first 350 ms. It does not carry Cue metadata.
    if previous is not None and cue.sec<.35:
        a=step(0.,.35,cue.sec)
        c.drawPaint(paint(0xffffff,.44*(1-a)))
        c.save()
        c.resetMatrix()
        c.drawImage(previous,0,0,sk.SamplingOptions(),paint(PAPER,1.-a))
        c.restore()
    c.restore()
    if subtitles:
        stage.sub(c,cue.caption)


def video_settings(out,width,fps,encoder):
    stream=out.add_stream(encoder,rate=fps)
    stream.codec_context.width,stream.codec_context.height=width,width*9//16
    stream.codec_context.pix_fmt="yuv420p"
    stream.time_base=Fraction(1,fps)
    stream.codec_context.gop_size=fps*2
    stream.codec_context.colorspace=1
    stream.codec_context.color_trc=1
    stream.codec_context.color_primaries=1
    stream.codec_context.color_range=1
    if encoder=="h264_nvenc":
        # Keep the selectable text, fine outlines and moving refracted
        # highlights sharp without spending most of the bit budget on
        # the large, softly animated backdrop. Use the same AVC profile
        # and BT.709 signalling in both prints for offline browser use.
        stream.codec_context.options={"preset":"p7","tune":"hq","rc":"vbr",
                        "cq":"19" if width>=3840 else "18","b":"0",
                        "rc-lookahead":"32","spatial-aq":"1","aq-strength":"5",
                        "bf":"3","b_ref_mode":"middle","multipass":"qres"}
    else:
        stream.codec_context.options={"crf":"16","preset":"veryfast","bf":"3","threads":"8"}
    return stream


def groups(cues):
    for _,items in itertools.groupby(cues,key=lambda x:x.chapter["id"]):
        yield list(items)


def index(cues):
    return [dict(id=group[0].chapter["id"],title=group[0].chapter[group[0].lang],
                 start=group[0].start,end=group[-1].start+group[-1].duration)
            for group in groups(cues)]


@contextmanager
def canvas(width,accelerate):
    """Offscreen graphics only. No window or desktop capture is involved."""
    if not accelerate:
        yield paper(width)
        return
    import glcontext
    ctx=glcontext.default_backend()(glversion=330,mode="standalone")
    try:
        with ctx:
            driver=sk.GrDirectContext.MakeGL()
            if not driver:
                raise RuntimeError("The optional Skia GL canvas could not start. Omit --gpu.")
            driver.setResourceCacheLimit(768*1024**2)
            try:
                frame=sk.ImageInfo.MakeN32Premul(width,width*9//16)
                surface=sk.Surface.MakeRenderTarget(driver,sk.Budgeted.kYes,frame,0)
                c=surface.getCanvas()
                c.scale(width/1920,width/1920)
                yield surface,c
            finally:
                driver.releaseResourcesAndAbandonContext()
    finally:
        ctx.release()


def render(cues,dest,width,encoder="libx264",music=True,subtitles=True,gpu=False):
    # Interleave real AAC packets in the same frame loop. A chapter is
    # the largest waveform we keep. This also bounds a long course build.
    started=time.monotonic()
    fps=cues[0].fps
    assert RATE%fps==0 and width%32==0
    dest=Path(dest)
    dest.parent.mkdir(parents=True,exist_ok=True)
    temp=dest.with_suffix(".partial.mp4")
    video_time=Fraction(1,fps)
    audio_time=Fraction(1,RATE)
    table=index(cues)
    count=sum(c.frames for c in cues)
    quantum=RATE//fps
    img=sk.ImageInfo.Make(width,width*9//16,sk.ColorType.kBGRA_8888_ColorType,sk.AlphaType.kPremul_AlphaType)
    pixels=np.empty((img.height(),width,4),np.uint8)
    lang=cues[0].lang
    with canvas(width,gpu) as (surface,c), av.open(str(temp),mode="w",options={"movflags":"+faststart"}) as out:
        out.metadata["title"]="CyberHand 01  ·  "+("安装与配置" if lang=="zh" else "Installation and setup")
        out.metadata["artist"]="CyberHand"
        out.metadata["comment"]="AI-generated narration · Manbo / BertVITS2pp"
        stream=video_settings(out,width,fps,encoder)
        audio=out.add_stream("aac",rate=RATE)
        audio.codec_context.layout="stereo"
        audio.codec_context.bit_rate=224000
        audio.time_base=audio_time
        code="zho" if lang=="zh" else "eng"
        audio.metadata["language"]=code
        stream.metadata["language"]=code
        if len(table)>1:
            out.set_chapters([{"id":i+1,"time_base":video_time,
                               "start":round(v["start"]*fps),"end":round(v["end"]*fps),
                               "metadata":{"title":v["title"]}} for i,v in enumerate(table)])
        previous=None
        for group in groups(cues):
            music_track=mix(group,music=music,draw=expose)
            audio_start=group[0].first
            for cue in group:
                for j in range(cue.frames):
                    frame=cue.first+j
                    now=cue.at(j/fps)
                    if previous is not None and j/fps>.35:
                        previous=None
                    draw(c,now,previous,subtitles)
                    if j==cue.frames-1 and cue is group[-1]:
                        previous=surface.makeImageSnapshot()
                    if not surface.readPixels(img,pixels,pixels.strides[0],0,0):
                        raise RuntimeError("Could not read the composited lesson surface")
                    sample=av.VideoFrame.from_ndarray(pixels,format="bgra")
                    frame_out=sample.reformat(format="yuv420p",src_colorspace="ITU709",dst_colorspace="ITU709")
                    frame_out.pts=frame
                    frame_out.time_base=video_time
                    for packet in stream.encode(frame_out):
                        out.mux(packet)
                    start=(frame-audio_start)*quantum
                    buf=np.ascontiguousarray(music_track[start:start+quantum].T)
                    sound=av.AudioFrame.from_ndarray(buf,format="fltp",layout="stereo")
                    sound.sample_rate=RATE
                    sound.pts=frame*quantum
                    sound.time_base=audio_time
                    for packet in audio.encode(sound):
                        out.mux(packet)
                    del sample,frame_out
                elapsed=time.monotonic()-started
                print(f"{lang} {cue.row['id']:<24} {frame+1:6}/{count} {elapsed:6.1f}s {(frame+1)/elapsed:4.1f} fps",flush=True)
        for track in (stream,audio):
            for packet in track.encode(None):
                out.mux(packet)
    temp.replace(dest)
    print(dest.name,count,"frames",count/fps,"s",dest.stat().st_size,"bytes")


def main():
    ap=ArgumentParser(description=__doc__)
    ap.add_argument("--lang",choices=LANG,required=True)
    ap.add_argument("--fps",type=int,choices=(24,25,30,48,50,60),default=30)
    ap.add_argument("--width",type=int,default=1920)
    ap.add_argument("--encoder",choices=("libx264","h264_nvenc"),default="libx264")
    ap.add_argument("--chapter",nargs="+")
    ap.add_argument("--line",nargs="+")
    ap.add_argument("--output",type=Path)
    ap.add_argument("--raw",action="store_true",help="Listen to new takes before packing")
    ap.add_argument("--voice-only",action="store_true")
    ap.add_argument("--gpu",action="store_true",help="Use an offscreen OpenGL canvas")
    ap.add_argument("--clean",action="store_true",help="Omit visible captions")
    args=ap.parse_args()
    cues=cut(args.lang,args.fps,args.chapter,args.line,args.raw)
    path=args.output or RELEASE/f"CyberHand-01-{args.lang}-{args.width*9//16}p.mp4"
    render(cues,path,args.width,args.encoder,not args.voice_only,not args.clean,args.gpu)


if __name__=="__main__":
    main()
