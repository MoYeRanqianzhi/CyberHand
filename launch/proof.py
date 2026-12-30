"""Inspect exact frame numbers from either cut, without a video encode.

One process keeps the camera, fonts and resident planes warm. Separate
labels in the sheet mean the saved full frames contain no inspection type.
A proof may hold nearby optical frames while Cycles is still shooting.
The export command explicitly disables that convenience.
"""
from argparse import ArgumentParser
from pathlib import Path
import time

import cv2
import numpy as np
from PIL import Image, ImageDraw
from continuity import CACHE, REEL, FPS, FRAMES
from camera import Camera
from paint import font


def frames(args):
    for item in args:
        if item in REEL:
            yield REEL[item]
        elif ":" in item:
            yield from range(*(int(v) for v in item.split(":")))
        else:
            yield int(item)


def contact(pairs,path,cell=620,cols=2):
    h=cell*9//16
    sheet=Image.new("RGB",(cols*cell,((len(pairs)+cols-1)//cols)*(h+24)),"#21273a")
    draw=ImageDraw.Draw(sheet)
    for index,(caption,frame) in enumerate(pairs):
        x=cell*(index%cols)
        y=(h+24)*(index//cols)
        if isinstance(frame,Path):
            with Image.open(frame) as img:
                pic=img.convert("RGB")
        else:
            pic=Image.fromarray(frame)
        sheet.paste(pic.resize((cell,h),Image.Resampling.LANCZOS),(x,y))
        draw.text((x+8,y+h+12),caption,"#fff",font("mono",14,500),"lm")
    sheet.save(path,quality=95,subsampling=0)


if __name__=="__main__":
    parser=ArgumentParser()
    parser.add_argument("frames",nargs="+",help="Individual frames, reel names or start:stop:stride")
    parser.add_argument("--lang",default="zh",choices=["zh","en","both"])
    parser.add_argument("--width",type=int,default=1280)
    parser.add_argument("--cell",type=int,default=580)
    parser.add_argument("--cols",type=int,default=2)
    parser.add_argument("--samples",type=int,default=1)
    parser.add_argument("--cache",type=int,default=940)
    parser.add_argument("--out",default="look")
    parser.add_argument("--master",action="store_true")
    args=parser.parse_args()
    take=CACHE/"proof"
    take.mkdir(exist_ok=True)
    pairs=[]
    first=time.monotonic()
    for lang in ["zh","en"] if args.lang=="both" else [args.lang]:
        camera=Camera(lang,args.width,proof=not args.master,capacity=args.cache)
        for n in frames(args.frames):
            assert 0<=n<FRAMES,n
            image=camera.frame(n,.38,args.samples)
            assert camera.ctx.error=="GL_NO_ERROR"
            path=take/f"{lang}-{n:04}.png"
            cv2.imwrite(str(path),image[:,:,::-1],[cv2.IMWRITE_PNG_COMPRESSION,2])
            pairs.append((f"{lang}  {n:04}     {n//3600:02}:{n//60%60:02}.{n%60:02}",path))
        if camera.uncut:
            print("Approximate optical timing",camera.uncut)
        camera.lib.empty()
        camera.ctx.release()
        del camera
    contact(pairs,take/(args.out+".jpg"),args.cell,args.cols)
    print(take,len(pairs),"frames in",round(time.monotonic()-first,1),"s")
