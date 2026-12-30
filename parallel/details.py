"""Cut 1:1 details from the final decoded UHD print. Keep all scales honest.

A detail never goes through a resize or a sharpening filter. Decode a
selected frame by its exact presentation timestamp. Convert the entire
frame before cropping so chroma at a boundary can see its real neighbours.
The contact sheet is a separate, explicitly reduced editorial overview.
"""
from argparse import ArgumentParser
from hashlib import sha256
import json
import subprocess

import av
import numpy as np
from PIL import Image, ImageDraw

from timeline import FPS,CACHE,FRAMES,REEL,master_frame,TITLE
from deliver_hands import STAGE,TEST,path,OUT
from screen_print import certified
from paint import font, BLACK, BLUE, SUB, face_for

# All rectangles below are relative to the *decoded*, zero-based UHD
# frame. They remain unscaled on a dense screen as well as on a monitor.
CUTS={
    "input":(184,360,802,3120,640,"原生输入框","Native editor"),
    "brush":(701,962,531,1584,1116,"笔锋与点睛","Ink and paper"),
    "splice":(1062,894,403,2048,1300,"剪辑与轨道","Film and tracks"),
    "inside":(1551,1060,389,1980,1140,"预览里的剪辑台","The suite inside the monitor"),
    "voice":(2182,120,802,2080,640,"原生语音条","Native voice input"),
    "schedule":(2647,460,239,2910,1820,"联动的提醒和演示","Reminder and live demo"),
    "chart":(3500,342,210,3148,1772,"报名曲线与增量","Signup curve and last hour"),
    "hands":(3637,1152,456,1648,1232,"协作中的光标","Cursors at work"),
    "stage":(3911,478,260,2884,1540,"演示稿登台","The slide on stage"),
    "command":(4206,507,676,2784,1032,"实际运行的脚本","The working script"),
    "phone":(4549,690,727,1540,1136,"手机网页的运费与按钮","Shipping and mobile controls"),
    "persistent":(5509,360,802,3120,640,"持续模式","Persistent mode"),
    "rust":(5905,216,812,3120,466,"Rust 回归测试","Rust regression test"),
    "pointer":(6001,316,533,1540,1136,"光标的点击位置","Pointer contact point"),
    "screens":(7201,1104,590,1632,1008,"屏幕细节","Monitor detail"),
}
OVERVIEW=[37,184,351,481,607,701,861,945,1062,1199,1317,1488,1551,1602,1784,1944,
          2182,2311,2440,2647,2708,2998,3122,3215,3326,3404,3500,3637,3837,3911,
          4034,4206,4320,4549,4751,4945,5214,5653,5905,6001,6103,6240,6545,7530]
assert len(OVERVIEW)==44 and sorted(OVERVIEW)==OVERVIEW
assert all(0<=n<FRAMES for n in OVERVIEW+[c[0] for c in CUTS.values()])
PROOF=OUT/"Proof"


def stamp(n):
    return f"{n//3600:02}:{(n//60)%60:02}:{n%60:02}"


def rgb(frame):
    h,w=frame.height,frame.width
    assert frame.format.name=="yuv420p" and (w,h)==(3840,2160)
    filt=("zscale=matrixin=709:rangein=limited:chromalin=left:matrix=gbr:"
          "range=full:filter=spline36:dither=none,format=gbrp,format=rgb24")
    cmd=["ffmpeg","-nostdin","-loglevel","error","-xerror","-f","rawvideo",
         "-pix_fmt","yuv420p","-s",f"{w}x{h}","-i","pipe:0","-frames:v","1",
         "-vf",filt,"-f","rawvideo","pipe:1"]
    raw=subprocess.check_output(cmd,input=frame.to_ndarray().tobytes())
    assert len(raw)==h*w*3
    return Image.frombytes("RGB",(w,h),raw)


def exact(file,positions):
    with av.open(str(file)) as container:
        video=container.streams.video[0]
        video.cctx.thread_type="AUTO"
        video.cctx.thread_count=7
        for n in sorted(set(positions)):
            pts=n/(FPS*video.time_base)
            assert pts.denominator==1
            container.seek(int(pts),stream=video,backward=True,any_frame=False)
            for f in container.decode(video):
                if f.pts<pts:continue
                assert f.pts==pts and not f.is_corrupt,(n,f.pts)
                yield n,rgb(f)
                break
            else:
                raise RuntimeError((file,n))


def sheet_title(pic,lang,detail=True):
    zh=lang=="zh"
    draw=ImageDraw.Draw(pic)
    text=(("4K 原寸细节" if zh else "4K detail at 1:1") if detail else
          TITLE[lang])
    x=72
    draw.text((x,86),"CyberHand",BLACK,font("brand",64,746),"lm")
    draw.line((464,60,464,121),"#b9cde7",3)
    draw.text((514,89),text,BLACK,font(face_for(text),54,638),"lm")
    if detail:
        info="3840 × 2160     /     60 fps     /     "+lang.upper()
    else:
        info=stamp(FRAMES)+"     /     60 fps     /     "+lang.upper()
    draw.text((pic.width-x,87),info,BLUE,font("mono",36,550),"rm")


def detail_sheet(cuts,lang):
    # Preserve complete borders in the pointer and input close-ups. The
    # numbers and labels have their own paper outside the decoded pixels.
    image=Image.new("RGB",(3264,2782),"#f0f5fc")
    sheet_title(image,lang)
    draw=ImageDraw.Draw(image)
    for key,x,y in [("input",72,234),("phone",72,983),
                    ("pointer",1652,983),("rust",72,2228)]:
        n,_,_,w,h,z,e=CUTS[key]
        text=z if lang=="zh" else e
        draw.text((x,y-46),text,BLACK,font(face_for(text),37,615),"lm")
        draw.text((x+w,y-45),f"{stamp(n)}     #{n:04}",SUB,font("mono",31,510),"rm")
        image.paste(cuts[key],(x,y))
        assert cuts[key].size==(w,h)
        assert image.crop((x,y,x+w,y+h)).tobytes()==cuts[key].tobytes()
    return image


def overview(frames,lang):
    w,h=640,360
    sheet=Image.new("RGB",(2*72+4*w+3*22,225+((len(OVERVIEW)+3)//4)*(h+66)),"#f0f5fc")
    sheet_title(sheet,lang,False)
    draw=ImageDraw.Draw(sheet)
    for i,n in enumerate(OVERVIEW):
        x,y=72+(i%4)*(w+22),187+(i//4)*(h+66)
        sheet.paste(frames[n],(x,y))
        draw.text((x,y+h+25),stamp(n),SUB,font("mono",25,450),"lm")
    return sheet

def export(lang,mode):
    destination=PROOF if mode=="film" else CACHE/("detail-"+mode)
    dest=destination/lang
    dest.mkdir(parents=True,exist_ok=True)
    names={v[0]:k for k,v in CUTS.items()}
    if mode=="film":
        file=path(lang,3840)
        report=certified(file)
        assert report["width"]==3840 and report["video"]["frames"]==FRAMES
        source=exact(file,[*names,*OVERVIEW])
    elif mode=="layout":
        source=((n,Image.open(master_frame(lang,n))) for n in names if master_frame(lang,n).is_file())
    else:
        file=STAGE/f"bench-{lang}-3840-print.mp4"
        which={TEST.index(n):n for n in names if n in TEST}
        source=((which[i],frame) for i,frame in exact(file,which))
    cuts={}
    thumbs={}
    marks=[]
    for n,im in source:
        with im:
            assert im.size==(3840,2160) and im.mode=="RGB"
            if n in names:
                key=names[n]
                _,x,y,w,h,_,_=CUTS[key]
                assert x>=0 and y>=0 and x+w<=im.width and y+h<=im.height
                cut=cuts[key]=im.crop((x,y,x+w,y+h))
                still=dest/f"{n:04}-{key}.png"
                cut.save(still,compress_level=5)
                with Image.open(still) as out:
                    assert out.tobytes()==cut.tobytes()
                marks.append(dict(n=n,key=key,rect=[x,y,w,h],
                                  rgb_sha256=sha256(cut.tobytes()).hexdigest()))
            if mode=="film" and n in OVERVIEW:
                thumbs[n]=im.resize((640,360),Image.Resampling.LANCZOS)
    print(lang,mode,list(cuts),flush=True)
    if mode=="bench":return
    detail_sheet(cuts,lang).save(destination/f"CyberHand-{lang}-details.png",compress_level=5)
    if mode=="film":
        assert len(thumbs)==len(OVERVIEW) and set(cuts)==set(CUTS)
        overview(thumbs,lang).save(destination/f"CyberHand-{lang}-overview.jpg",
                                  quality=96,subsampling=0)
        manifest=dict(source=file.name,sha256=report["sha256"],fps=FPS,
                      index="zero-based",rect="x y width height",crops=marks)
        (dest/"frames.json").write_text(json.dumps(manifest,indent=2),encoding="utf-8")


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("lang",choices=["zh","en","both"])
    p.add_argument("--mode",choices=["layout","bench","film"],default="film")
    a=p.parse_args()
    for l in (["zh","en"] if a.lang=="both" else [a.lang]):
        export(l,a.mode)
