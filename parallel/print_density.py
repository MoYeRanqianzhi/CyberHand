"""Check actual distribution pixels at both sizes, including the mosaic.

Do not compare a half-size release to the full-size frame or to another
compressed file. For each size use the print's own zscale filter and the
same pixel centres as the encoder. Work on decoded luma before another
YUV -> RGB roundtrip. The independent 4K loupe handles RGB inspection.
"""
from argparse import ArgumentParser
import json
import subprocess

import av
import numpy as np
from PIL import Image

from timeline import CACHE,FPS,master_frame,read
from deliver_hands import path,video_filter,NAMES
from screen_print import certified
from details import CUTS

OUT=CACHE/"density"
REGIONS={k:row[:5] for k,row in CUTS.items()}
# The printed grid straddles two very different densities on the way to
# the brand. An average over sky and glass would miss a damaged grid.
REGIONS.update(draft=(5351,90,44,2628,806), retreat=(5640,908,444,2048,1220),
               halo=(5912,1156,600,1520,998), identity=(6360,1030,310,1780,1514))


def source(lang,n,w):
    cmd=["ffmpeg","-nostdin","-v","error","-xerror","-filter_threads","4",
         "-i",str(master_frame(lang,n)),"-vf",video_filter(w),"-f","rawvideo","pipe:1"]
    raw=subprocess.check_output(cmd)
    h=w*9//16
    assert len(raw)==w*h*3//2
    return np.frombuffer(raw,dtype=np.uint8,count=w*h).reshape(h,w)


def decode(file,width,numbers):
    with av.open(str(file)) as video:
        stream=video.streams.video[0]
        stream.cctx.thread_type="AUTO"
        stream.cctx.thread_count=5
        for n in numbers:
            pos=n/(stream.time_base*FPS)
            assert pos.denominator==1
            video.seek(int(pos),stream=stream,backward=True,any_frame=False)
            for f in video.decode(stream):
                if f.pts<pos:continue
                assert f.pts==pos and not f.is_corrupt and f.width==width
                p=f.planes[0]
                plane=np.ndarray((p.height,p.line_size),np.uint8,buffer=p)
                yield plane[:,:width].copy()
                break
            else:
                raise ValueError((file,n))


def statistics(reference,print_):
    """Two signed directions per adjacent pair. Weight strong transitions
    instead of the many untouched background pixels. The gain is the
    least-squares fit to the original signed edge amplitudes, not a
    percentage of visual detail. Weak edges in the grid are included.
    """
    def steps(y):
        return np.concatenate([np.diff(y.astype(np.float32),axis=i).ravel() for i in (0,1)])
    src=steps(reference)
    dst=steps(print_)
    active=np.abs(src)>=16
    x=src[active].astype(np.float64)
    y=dst[active].astype(np.float64)
    assert len(x)>120
    gain=(x*y).sum()/(x*x).sum()
    error=np.abs(print_.astype(np.int16)-reference)
    return dict(edges=len(x),gain=round(float(gain),5),
                mae=round(float(error.mean()),4),p99=int(np.percentile(error,99)),
                lost=int(np.count_nonzero(x*y<=0)),maximum=int(error.max()))


def inspect(lang,w):
    movie=path(lang,w)
    print("Measuring",movie.name,flush=True)
    report=certified(movie)
    root=OUT/movie.stem
    root.mkdir(parents=True,exist_ok=True)
    rows={}
    ordered=sorted(REGIONS,key=lambda k:REGIONS[k][0])
    frames=decode(movie,w,[REGIONS[k][0] for k in ordered])
    for label,plane in zip(ordered,frames,strict=True):
        n,x,y,b,h=REGIONS[label]
        scale=3840//w
        cropped=np.s_[y//scale:(y+h)//scale,x//scale:(x+b)//scale]
        # Same integer rectangle and sample mask on both sides.
        a=source(lang,n,w)[cropped]
        b=plane[cropped]
        result=statistics(a,b)
        rows[label]=dict(frame=n,width=a.shape[1],height=a.shape[0],**result)
        # Keep one-to-one luma strips for visual review of the hardest
        # little regions without putting test materials in release ZIPs.
        if label in ("input","splice","hands","screens","halo","rust","phone"):
            mid=lambda n,r:slice(max(0,n//2-r),min(n,n//2+r))
            region=np.s_[mid(a.shape[0],180),mid(a.shape[1],350)]
            pair=[np.clip((image[region].astype(np.float32)-16.)*255/219,0,255)
                  .round().astype(np.uint8) for image in (a,b)]
            Image.fromarray(np.concatenate(pair,axis=1)).save(root/(label+".png"))
        print(label,result,flush=True)
    summary={"file":movie.name,"width":w,"sha256":report["sha256"],
             "units":"limited 8-bit luma","threshold":16,"regions":rows}
    (root/"readings.json").write_text(json.dumps(summary,indent=2),encoding="utf-8")
    worst=min(rows,key=lambda k:rows[k]["gain"])
    # Conservative alarms, never a claim that a particular measured
    # score allows an editor to skip looking at the critical crops.
    print(movie.name,"weakest",worst,rows[worst]["gain"],flush=True)
    assert rows[worst]["gain"]>.80 and max(s["mae"] for s in rows.values())<3
    return summary


def validated(report):
    """Refuse to copy a prior export's readings into the new handoff.

    The viewable PNG pairs are 4K only. In the report keep separate,
    identified data for *both* sizes, including the dense moving grid.
    """
    movie=OUT/report["file"].removesuffix(".mp4")
    result=read(movie/"readings.json")
    for key in ("file","width","sha256"):assert result[key]==report[key]
    scale=3840//report["width"]
    assert result["threshold"]==16 and result["units"]=="limited 8-bit luma"
    assert set(result["regions"])==set(REGIONS)
    for name,(n,x,y,w,h) in REGIONS.items():
        item=result["regions"][name]
        assert item["frame"]==n and item["edges"]>120
        assert item["width"]==(x+w)//scale-x//scale
        assert item["height"]==(y+h)//scale-y//scale
        assert item["gain"]>.8 and item["mae"]<3
    return {key:result[key] for key in ("units","threshold","regions")}


if __name__=="__main__":
    p=ArgumentParser(description=__doc__)
    p.add_argument("lang",choices=["zh","en","both"])
    a=p.parse_args()
    for lang in (["zh","en"] if a.lang=="both" else [a.lang]):
        for w in NAMES:inspect(lang,w)
