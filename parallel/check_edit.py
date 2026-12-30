"""Continuity checks for a frame-accurate six-track edit.

The nested view has two independent depths. A delayed picture can contain
a chain of earlier timecodes. The projected next job intentionally pierces
only four gates, so don't advertise the trace length as legible screens.
"""
from argparse import ArgumentParser
import json
import numpy as np

from timeline import CACHE,REEL,master_frame
from conductor import CUES,LAND,carry,crew,assistants,monitor
from stagecraft import flight_plan
from rushes import tunnel
from camera import picture


def discrete_labels():
    """Catch double-exposed digits without reducing motion sampling.

    Inspect the chart lookup and the actual text passed to the camera
    when replacing the time. Even one subframe with a different reading
    leaves visible ghost type. Geometry is checked on the final images.
    """
    from types import SimpleNamespace
    from growth import observation,SIGNUPS
    from reschedule import UPDATE,field,BEFORE,AFTER
    from expose import samples

    def exposures(part,t):
        count=samples(REEL[part]+t)
        return [t+.39*((i+.5)/count-.5) for i in range(count)]

    observed=[]
    for t in range(72,191):
        indices={observation(u) for u in exposures("desk",t)}
        assert len(indices)==1,("mixed signups",t,indices)
        index=indices.pop()
        if not observed or index!=observed[-1]:observed.append(index)
    assert observed==list(range(len(SIGNUPS)))

    def skip(*args,**kwargs):pass
    for lang in ("zh","en"):
        calls=[]
        def record(x,y,text,*args,**kwargs):calls.append(text)
        camera=SimpleNamespace(lang=lang,zh=lang=="zh",text=record,box=skip,line=skip)
        for i,change in enumerate(UPDATE[:3]):
            for t in range(change-1,change+2):
                calls.clear()
                for u in exposures("sync",t):field(camera,u,i)
                expected=BEFORE if t<change else AFTER
                assert set(calls)=={expected.display(lang,"start")},(lang,i,t,calls)
    return dict(observations=len(observed),time_changes_per_language=3)


def choreograph():
    depth=[]
    primary=[]
    secondary=[]
    for n in range(800):
        # A previous gate must refer to a finished frame. This also rules
        # out self-reference in the capture queue on a sparse re-render.
        before=monitor(n)
        d=0
        while before>=900:
            next_image=monitor(before-900)
            # The opening hold can point to the prior reel's last
            # frame, already complete before this sequence begins.
            assert next_image<900 or next_image<=before-24
            before=next_image
            d+=1
        depth.append(d)
        primary.append(sum(a>.99 for role,x,y,z,a,h,label in crew(n)))
        secondary.append(sum(a>.99 for role,x,y,a,h in assistants(n)))
        if n>=650:
            matrix=tunnel(n,n)
            assert np.linalg.det(matrix)>0
    assert np.allclose(matrix/matrix[2,2],np.eye(3),atol=1.e-7)
    full=sum(a==20 and b==33 for a,b in zip(primary,secondary))
    assert full>=160 and max(depth)>=8
    for tag,(_,stop,*_) in CUES.items():
        x,y,w,h,px,py,z=carry(stop,tag)
        assert np.allclose((x-w/2,y-h/2,w,h),LAND[tag])
        row=next(v for v in crew(stop) if v[0]==("copy" if tag=="title" else tag))
        assert z==0 and np.allclose(row[1:3],(px,py)) and row[4]>.99
    # Evaluate the arc *between* frames. A legal endpoint can still
    # cover the title on the way past it if the grip or tempo changes.
    clearance=[]
    for t in np.linspace(206,248,841):
        x,y,w,h,*_=carry(t,"dissolve")
        a,b,W,H,*_=carry(t,"title")
        clearance.append(max(abs(a-x)-(w+W)/2,abs(b-y)-(h+H)/2))
    assert min(clearance)>2.,min(clearance)
    jobs=list(flight_plan())
    assert len(jobs)==317
    return dict(primary=max(primary),secondary=max(secondary),together_frames=full,
                held_labels=discrete_labels(),
                landings=len(CUES),min_title_clearance=round(float(min(clearance)),3),
                longest_monitor_trace=max(depth),exit_apertures=4,stage_routes=len(jobs))


def joins(lang):
    # Near-identical images should meet on the painting and the next
    # job. Measure pixels after both GL passes including any quantization.
    cuts={}
    for name in ("cut","show"):
        n=REEL[name]
        prev=picture(master_frame(lang,n-1)).astype(np.int16)
        image=picture(master_frame(lang,n))
        diff=np.abs(prev-image)
        cuts[name]=dict(mean=round(float(diff.mean()),4),peak=int(diff.max()),
                        p99=round(float(np.percentile(diff,99)),3))
        print(lang,n,cuts[name],flush=True)
        if diff.mean()>1.0:raise ValueError((name,n,"visible seam"))
    return cuts


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--layout",action="store_true")
    args=p.parse_args()
    result=choreograph()
    print(result,flush=True)
    if not args.layout:
        result["joins"]={lang:joins(lang) for lang in ("zh","en")}
        (CACHE/"assembly.json").write_text(json.dumps(result,indent=2),encoding="utf-8")
