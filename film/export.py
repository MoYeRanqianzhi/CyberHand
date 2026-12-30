"""Stream one native UHD render into the master and review encoders.

The desktop CLI is not involved in film encoding. FFmpeg receives only
the raw frames produced by our OpenGL context, plus the generated mix.
Cache intermediates until both encoders succeed to avoid publishing a
partially written file in release/. All master timestamps derive from
the same integer frame count as the cues in reels.py.
"""
import argparse
import json
from pathlib import Path
import subprocess
import time

import soundfile as sf

from engine import Stage
from reels import CACHE, OUT, FPS, END, WALL


def outputs(name, width, quick):
    streams = [(width, "4K" if width == 3840 else "1080p")]
    if width == 3840 and not quick:
        streams.append((1920, "1080p"))
    return [(size, OUT/f"{name}-{label}.mp4") for size,label in streams]


def command(width, targets, sound, hardware):
    command = ["ffmpeg","-hide_banner","-loglevel","error","-nostdin","-y",
               "-f","rawvideo","-pix_fmt","rgb24","-framerate",str(FPS),
               "-video_size",f"{width}x{width*9//16}","-i","pipe:0","-i",str(sound)]
    for size, path in targets:
        # Convert once from full-range RGB into tagged, limited-range YUV.
        # The HD copy branches from the original RGB stream, never from
        # the lossy UHD file. Preserve small type with a Lanczos kernel.
        # NVENC may inherit unspecified primaries from the RGB input
        # despite the stream options. Tag frames as well as the container.
        filt = (f"scale={size}:{size*9//16}:in_range=full:out_range=tv:"
                "out_color_matrix=bt709:flags=lanczos+accurate_rnd+full_chroma_int,format=yuv420p,"
                "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709")
        command += ["-map","0:v:0","-map","1:a:0","-vf",filt,"-r",str(FPS)]
        if hardware:
            command += ["-c:v","h264_nvenc","-preset","p7","-tune","hq",
                        "-rc:v","vbr","-cq:v","13" if size==3840 else "15",
                        "-b:v","0","-spatial-aq","1","-temporal-aq","1","-bf","3"]
        else:
            command += ["-c:v","libx264","-preset","medium","-crf","15","-threads:v","12"]
        command += ["-g","120","-profile:v","high","-color_range","tv",
                    "-colorspace","bt709","-color_primaries","bt709","-color_trc","bt709",
                    "-c:a","aac","-b:a","320k","-ar","48000","-ac","2",
                    "-movflags","+faststart+write_colr","-metadata","title=CyberHand | 周五，准时开场 · 概念样片",
                    str(path)]
    return command


def render(name, width, hardware, quick):
    total=round(FPS*END)
    sound=CACHE/"master.wav"
    with sf.SoundFile(sound) as track:
        if (track.samplerate, len(track), track.channels)!=(48000, round(48000*END),2):
            raise RuntimeError("Rebuild the concept score with film/score.py")
    targets=outputs(name,width,quick)
    staged=[(size,CACHE/("encoding-"+path.name)) for size,path in targets]
    cmd=command(width,staged,sound,hardware)
    stage=Stage(width)
    started=time.perf_counter()
    with subprocess.Popen(cmd,stdin=subprocess.PIPE) as enc:
        try:
            for n in range(total):
                # No video is decoded on the outgoing path. Draw by
                # exact local time so any frame can also be proofed on its own.
                frame=stage.image(n/FPS,integrate=not quick)
                if enc.stdin.write(memoryview(frame).cast("B"))!=frame.nbytes:
                    raise IOError("Incomplete video frame")
                if n%150==0 or n==total-1 or n==round(FPS*WALL):
                    err=stage.ctx.error
                    if err!="GL_NO_ERROR":
                        raise RuntimeError(err)
                    seconds=time.perf_counter()-started
                    print(f"{n+1:4}/{total}  timeline {n/FPS:6.2f}  render {seconds:6.1f} s"
                          f"  {(n+1)/max(.01,seconds):5.1f} fps", flush=True)
        finally:
            enc.stdin.close()
        if enc.wait()!=0:
            raise RuntimeError("FFmpeg could not finish the masters")
    for (_,tmp),(size,path) in zip(staged,targets):
        data=json.loads(subprocess.check_output(
            ["ffprobe","-v","error","-show_streams","-of","json",str(tmp)]))
        streams={s["codec_type"]:s for s in data["streams"]}
        v,a=streams["video"],streams["audio"]
        if (int(v["nb_frames"]),v["width"],v["height"])!=(total,size,size*9//16):
            raise RuntimeError(v)
        if not all(v.get(k)=="bt709" for k in ("color_space","color_transfer","color_primaries")):
            raise RuntimeError("Incomplete Rec.709 metadata")
        if abs(float(a["duration"])-END)>.022:
            raise RuntimeError(a)
        tmp.replace(path)
        print(path, path.stat().st_size, "bytes", flush=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("--name",default="CyberHand-Concept-zh")
    parser.add_argument("--hd-only",action="store_true",help="Render a quick review at 1920 pixels")
    parser.add_argument("--cpu",action="store_true",help="Use libx264 instead of NVIDIA encoding")
    options=parser.parse_args()
    if options.name!=Path(options.name).name:
        raise ValueError("Pass a file stem, not a path")
    render(options.name,1920 if options.hd_only else 3840,not options.cpu,options.hd_only)
