"""Bilingual cover prints from a clean Cycles exposure of the glass pointer.

The painting and the final monitor composition are deliberately absent.
A person discovering the film sees two concrete capabilities. Preserve the
actual reveal for the last movement. The viewer tab uses an independent
transparent sample from the product's own pointer renderer.
"""
from argparse import ArgumentParser
import cv2
import numpy as np
from PIL import Image

from continuity import CACHE, OUT, OPTICS, NATIVE
from paint import word

ART=OUT/"Artwork"
STILL=CACHE/"optical"/"cover"/"glass"/"0056.png"


def mark():
    src=np.fromfile(NATIVE/"probe-000.rgba",np.uint8).reshape(2048,2048,4)
    alpha=src[:,:,3:].astype(np.float32)
    # Promote byte channels before the multiplication to avoid uint8 wrap.
    rgb=np.clip(np.round(255.*src[:,:,:3].astype(np.float32)/np.maximum(alpha,1)),0,255)
    assert rgb[1024,1024].tolist()==[245,255,255]
    icon=Image.fromarray(np.dstack((rgb,alpha)).astype(np.uint8))
    raw=icon.crop(icon.getbbox())
    logo=Image.new("RGBA",(max(raw.size),)*2)
    logo.paste(raw,((logo.width-raw.width)//2,(logo.height-raw.height)//2))
    logo.resize((256,256),Image.Resampling.LANCZOS).save(ART/"pointer.png")


def poster(lang,photo,dest):
    # Integrate the high-bit-depth still before quantizing to the output
    # byte. Pillow would otherwise drop the low bits on RGB PNG import.
    raw=cv2.imread(str(photo),cv2.IMREAD_UNCHANGED)
    assert raw is not None and raw.shape[1]>=3840
    assert raw.shape[1]*9==raw.shape[0]*16
    rgb=cv2.resize(raw,(3840,2160),interpolation=cv2.INTER_AREA)[:,:,2::-1]
    if rgb.dtype==np.uint16:rgb=np.rint(rgb/257.).astype(np.uint8)
    out=Image.fromarray(rgb)
    def title(x,y,text,size,weight,face,tracking,ink,stops=None):
        a=word(text,size,weight,face,tracking,d=5,ink=ink,stops=stops)
        a=a.resize((round(a.width*.4),round(a.height*.4)),Image.Resampling.LANCZOS)
        assert a.width+2*x<2152,(text,a.width)
        out.paste(a,(x*2,round(y*2-a.height/2)),a)
    title(132,467,"CyberHand",173,723,"brand",-9.3,"#112039")
    stops=((0.,"#104893"),(.45,"#1a62c3"),(.81,"#414cbb"),(1.,"#672ca9"))
    if lang=="zh":
        title(142,636,"会用电脑，也会写代码。",69,615,"zh",-2.1,"white",stops)
    else:
        title(142,633,"Uses your apps. Writes code.",61,621,"en",-2.0,"white",stops)
    # Full-resolution RGB is the source for both exports. The small JPEG
    # also works as an instant local video poster before any frame decodes.
    base="CyberHand-"+lang
    out.save(dest/(base+"-cover.png"),compress_level=4)
    out.resize((1920,1080),Image.Resampling.LANCZOS).save(
        dest/(base+"-cover.jpg"),quality=96,subsampling=0,optimize=True)


def run(study=False):
    output=CACHE/"art" if study else ART
    output.mkdir(exist_ok=True,parents=True)
    for lang in ("zh","en"):
        poster(lang,OPTICS/"glass/0056.png" if study else STILL,output)
    if not study:mark()


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--study",action="store_true")
    run(p.parse_args().study)
