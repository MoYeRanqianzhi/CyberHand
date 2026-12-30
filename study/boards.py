"""Prepare the local 4K studies and portable images for the director's page.

Keep the source labels outside each still. In particular the editor plates
come from the product test, without any draws over those pixels. The first
review reel remains only a local source for the historical comparisons.
"""
import argparse
import json
from pathlib import Path
import sys

import numpy as np
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"film"))
from reels import Movie, SMALL, HAND, OUT, CACHE, font

PROOFS=ROOT/"docs"/"frames"
PLATES=CACHE/"ui-print"
LIGHT=CACHE/"optics"
FULL=OUT/"Studies"


def headline(locale):
    """Set English and Chinese independently in the same clear copy area.

    The brand's Latin cap height is aligned to the ideographic optical
    center, not its em square. Keep punctuation and its hanging spaces
    out of the alignment of successive lines.
    """
    still=Image.open(LIGHT/"glass-print.png").convert("RGB")
    zh=locale=="zh"
    lines=([("开发", "zh"),("CyberHand", "brand"),("，","zh")],
           [("也用", "zh"),("CyberHand", "brand"),("。","zh")]) if zh else (
           [("We use CyberHand","en")],[("to build CyberHand.","en")])
    for i,line in enumerate(lines):
        mask=Image.new("L",(2080,456),0)
        draw=ImageDraw.Draw(mask)
        x=40
        for text,face in line:
            pt={"zh":186,"brand":195,"en":183}[face]
            weight={"zh":593,"brand":698,"en":628}[face]
            f=font(face,pt,weight)
            adjust={"zh":-3,"brand":-7.1,"en":-6.2}[face]
            if face=="brand":
                x+=40
            for j,c in enumerate(text):
                # Include real kerning in the running origin, but avoid
                # accumulating rounding errors over a 4K typeset line.
                dx=f.getlength(text[:j+1])-f.getlength(c)+adjust*j
                y=234 if face=="zh" else 232
                draw.text((round(x+dx),y),c,255,f,anchor="lm")
            x+=f.getlength(text)+adjust*(len(text)-1)
        if not 0<x<2040:
            raise ValueError("Adjust the headline to fit the copy area")
        mask=mask.crop(mask.getbbox())
        if i==0:
            foreground=Image.new("RGB",mask.size,"#111b32")
        else:
            stops=[(0,"1258bc"),(.50,"1e5ecd"),(.79,"414adc"),(1.,"6638bc")]
            coords=[n for n,s in stops]
            ramp=np.linspace(0.,1.,mask.width)
            rgb=np.array([[int(s[n:n+2],16) for n in (0,2,4)] for _,s in stops])
            colors=np.stack([np.interp(ramp,coords,arr) for arr in rgb.T],axis=-1)
            foreground=Image.fromarray(np.repeat(np.uint8(colors)[None,:,:],mask.height,axis=0))
        centers=(930,1205) if zh else (947,1183)
        still.paste(foreground, (324, round(centers[i]-mask.height/2)),mask)
    return still


def study(name, image):
    if image.size!=(3840,2160):
        raise ValueError(f"{name}: expected a complete 4K source")
    image.save(FULL/(name+".png"))
    image.resize((1920,1080), Image.Resampling.LANCZOS).save(
        PROOFS/(name+".webp"), quality=96, method=6)


def editor():
    info=json.loads((PLATES/"input.json").read_text(encoding="utf-8"))
    brief=json.loads((ROOT/"study"/"brief.json").read_text(encoding="utf-8"))
    results=json.loads((PLATES/"readback.json").read_text(encoding="utf-8"))
    for locale in ["zh","en"]:
        if info[locale]!=brief[locale]:
            raise RuntimeError("Re-run study/native.py after changing a prompt")
        states=[r for r in results if r["locale"]==locale]
        if [r["action"] for r in states]!=["Voice","Send","Stop","Steer","Send"]:
            raise RuntimeError("Review the product state changes")
        with Image.open(PLATES/(locale+".png")) as pic:
            roi=pic.crop(info["rect"])
            if roi.tobytes()!=Image.open(PLATES/(locale+"-draft.png")).tobytes():
                raise RuntimeError("Do not retouch the native editor plate")
            study("harness-"+locale,pic)
        for state in states:
            key=locale+"-"+state["state"]
            pic=Image.open(PLATES/(key+".png")).convert("RGB")
            pic.resize((1872,384),Image.Resampling.LANCZOS).save(
                PROOFS/(key+".webp"),lossless=True, method=5)
        study("development-"+locale,headline(locale))
    study("contact",Image.open(LIGHT/"code-print.png").convert("RGB"))


def archive():
    """Small uncropped reference frames. The discarded concept cannot
    become the cover, the default preview, or a source of UI geometry.
    """
    for path,shots in [
            (SMALL, [("ink",6.5),("timeline",29.27)]),
            (HAND, [("work",51.5)]),
            (OUT/"CyberHand-Concept-zh-1080p.mp4",
             [("draft",4.59),("scatter",13.37),("track",18.57),("dark",40.8),
              ("wall",63.45)])]:
        video=Movie(path)
        for name,second in shots:
            frame=Image.fromarray(video.rgb(round(second*60),1120,630))
            frame.save(PROOFS/("ref-"+name+".webp"),quality=88,method=5)
        video.file.close()


if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("--references",action="store_true",help="Refresh the optional archive comparisons")
    opts=p.parse_args()
    FULL.mkdir(parents=True,exist_ok=True)
    PROOFS.mkdir(parents=True,exist_ok=True)
    editor()
    if opts.references:
        archive()
