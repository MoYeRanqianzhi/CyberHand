"""H.264 and stereo AAC for distribution, using only the finished UHD edit.

Compressed picture never becomes input to the HD export. Y'CbCr matrix,
chroma location, gamut and display range are explicit at both sizes. Retain
the instrument and effects master as float PCM until the final audio encode.
"""
from argparse import ArgumentParser
import json
import os
import subprocess
import time

from timeline import CACHE,FRAMES,RATE,FPS,REELS as PARTS,master_frame,TITLE
from expose import read_log,receipt,fingerprint,ready

# This private release candidate and the published folder are deliberately
# separate. A failed encode or inspection cannot replace a user's last file.
# Leave the feedback print addressable while mastering the longer edition.
OUT=CACHE/"extended-delivery"
REELS=CACHE/"frames"
from codec_preview import AAC

STAGE=CACHE/"encode"
NAMES={3840:"4K60",1920:"1080p60"}
TITLES={lang:"CyberHand | "+s for lang,s in TITLE.items()}
LANGS={"zh":"zho","en":"eng"}
# Keep the four new launch details inside the short test as well. The
# master shot numbers used in the loupe are 2182, 2647, 3500 and 3911.
# Each interval is one second. Stop before a second chapter would begin
# in the trial player. This discontinuous test stays out of the delivery.
TEST=[n for lo in (8,151,432,668,2124,2618,3454,3878,4157,4524,5614,5860,5963,6411)
      for n in range(lo,lo+60)]
assert TEST==sorted(set(TEST)) and len(TEST)<PARTS["cut"][0]


def path(lang,width):
    return OUT/f"CyberHand-{lang}-{NAMES[width]}.mp4"


def video_filter(width):
    # Source RGB has already received the SDR display grade. Preserve
    # those code values. Convert primaries only once at full precision
    # and filter chroma on a left-sited grid, as advertised by the VUI.
    return ("format=gbrp,zscale="
            f"w={width}:h={width*9//16}:filter=spline36:"
            "matrixin=gbr:matrix=709:rangein=full:range=limited:"
            "primariesin=709:primaries=709:transferin=709:transfer=709:"
            "chromal=left:dither=ordered,format=yuv420p,"
            "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709")


def compression(width,encoder):
    uhd=width==3840
    common=["-profile:v","high","-level:v","5.2" if uhd else "4.2",
            "-g","120","-bf","3","-maxrate","206M" if uhd else "54M",
            "-bufsize","246M" if uhd else "62M"]
    if encoder=="nvenc":
        return ["-c:v","h264_nvenc","-preset","p7","-tune","hq","-rc","vbr",
                "-cq","13" if uhd else "14","-b:v","0","-multipass","fullres",
                "-rc-lookahead","24","-spatial-aq","1","-aq-strength","6",
                "-temporal-aq","1","-b_ref_mode","middle",*common]
    quality={"x264":("14.25","14.5"),"fine":("12.5","13.0"),
             "detail":("10.5","12"),"print":("8.75","11.5")}[encoder]
    preset="slower" if encoder in ("detail","print") else "slow"
    return ["-c:v","libx264","-preset",preset,"-crf",quality[0 if uhd else 1],
            "-threads:v","16","-refs",("5" if uhd else "4"),"-x264-params",
            "rc-lookahead=60:aq-mode=3:aq-strength=0.82:deblock=-1,-1:colorprim=bt709:"
            "transfer=bt709:colormatrix=bt709:force-cfr=1",*common]


def verify_source(lang):
    # The receipt is written only after the PNG lands. A stopped take or
    # even a single hole in the middle must not result in a short movie.
    for name,(lo,hi) in PARTS.items():
        seen=read_log(receipt(lang,name),fingerprint(lang,name))
        for n in range(lo,hi):
            if not ready(lang,n,seen,False):
                raise ValueError(f"{lang}/{name} unverified frame {n}")
    print(lang,"frame receipts match",FRAMES,flush=True)


def strip(lang):
    root=STAGE/"strip"/lang
    root.mkdir(parents=True,exist_ok=True)
    for i,n in enumerate(TEST):
        src=master_frame(lang,n)
        dst=root/f"{i:05}.png"
        if dst.exists() and src.samefile(dst):continue
        # Hardlinks track the exact rendered source without decoding and
        # recompressing stills through a different PNG implementation.
        tmp=dst.with_suffix(".link")
        tmp.unlink(missing_ok=True)
        os.link(src,tmp)
        tmp.replace(dst)
    return root


def probe(file,count,width,lang):
    info=json.loads(subprocess.check_output(["ffprobe","-v","error","-show_streams",
                    "-show_format","-of","json",str(file)]))
    video,audio=info["streams"]
    assert (video["codec_name"],video["pix_fmt"],video["profile"])==("h264","yuv420p","High")
    assert int(video["nb_frames"])==count
    assert (video["width"],video["height"])==(width,width*9//16)
    assert video["avg_frame_rate"]==video["r_frame_rate"]==f"{FPS}/1"
    for k in ("color_space","color_transfer","color_primaries"):
        assert video[k]=="bt709",video
    assert video["color_range"]=="tv" and video["chroma_location"]=="left"
    assert audio["codec_name"]=="aac" and int(audio["sample_rate"])==RATE
    assert audio["channels"]==2 and audio["tags"]["language"]==LANGS[lang]
    assert info["format"]["tags"]["title"]==TITLES[lang]
    for s in (video,audio):
        assert float(s["start_time"])==0. and abs(float(s["duration"])-count/FPS)<.001,s
    with file.open("rb") as f:
        header=f.read(512)
        assert 0<header.find(b"moov")<150
    return info


def encode(lang,width,encoder,trial):
    STAGE.mkdir(parents=True,exist_ok=True)
    dest=STAGE/f"bench-{lang}-{width}-{encoder}.mp4" if trial else path(lang,width)
    dest.parent.mkdir(exist_ok=True,parents=True)
    work=STAGE/(dest.stem+".in-progress.mp4")
    track=CACHE/"sound"/f"master-{lang}.wav"
    if not trial:
        from bank import take_provenance
        from hashlib import sha256
        from timeline import read
        # The meter is a photographed waveform. Do not print an older
        # audio mix over a desk whose strip represents different audio.
        suite=read(CACHE/"suite"/lang/"suite.json")
        bank=read(CACHE/"wall/master"/lang/"bank.json")
        assert bank["takes"]==take_provenance(lang)
        assert all(sha256((CACHE/"sound"/(name+".wav")).read_bytes()).hexdigest()==digest
                   for name,digest in suite["stems"].items())
    source=strip(lang) if trial else REELS/lang
    count=len(TEST) if trial else FRAMES
    command=["ffmpeg","-hide_banner","-nostdin","-loglevel","warning","-y","-xerror",
             "-stats_period","5","-progress","pipe:1","-nostats",
             "-filter_threads","6","-framerate",str(FPS),"-start_number","0",
             "-threads","8","-i",str(source/"%05d.png"),"-channel_layout","stereo","-i",str(track),
             "-map","0:v:0","-map","1:a:0","-map_metadata","-1",
             "-t",str(count/FPS),"-fps_mode","cfr","-vf",video_filter(width),
             *compression(width,encoder),"-chroma_sample_location","left",
             "-colorspace","bt709","-color_trc","bt709","-color_primaries","bt709",
             "-color_range","tv","-video_track_timescale","60000",
             *AAC,"-metadata:s:a:0","language="+LANGS[lang],
             "-metadata:s:v:0","language="+LANGS[lang],"-metadata","title="+TITLES[lang],
             "-movflags","+faststart+write_colr",str(work)]
    start=time.monotonic()
    print("encoding",dest.name,encoder,count,flush=True)
    with subprocess.Popen(command,stdout=subprocess.PIPE,text=True,encoding="utf-8") as job:
        for line in job.stdout:
            if line.startswith("frame="):
                frame=int(line.split("=")[-1])
                print(dest.name,frame,"/",count,round(time.monotonic()-start,2),"s",flush=True)
    if job.returncode:raise subprocess.CalledProcessError(job.returncode,command)
    info=probe(work,count,width,lang)
    print(dest.name,round(work.stat().st_size/2**20,2),"MiB",
          round(int(info["format"]["bit_rate"])/1e6,2),"Mb/s",flush=True)
    work.replace(dest)
    (STAGE/(dest.stem+".json")).write_text(json.dumps(
        {"encoder":encoder,"args":command,"probe":info},indent=2,ensure_ascii=False),
        encoding="utf-8")
    return dest


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("lang",choices=["zh","en","both"])
    p.add_argument("--width",type=int,choices=list(NAMES))
    p.add_argument("--encoder",choices=["nvenc","x264","fine","detail","print"],default="print")
    p.add_argument("--bench",action="store_true")
    args=p.parse_args()
    for lang in (["zh","en"] if args.lang=="both" else [args.lang]):
        if not args.bench:verify_source(lang)
        for width in ([args.width] if args.width else NAMES):
            encode(lang,width,args.encoder,args.bench)
