"""Registration between the instanced screens and the Cycles model.

No OpenGL, Blender or SciPy dependencies. Both engines convert this one
angular size into the units of their respective cameras. The rays through
the solid and the moving projection meet at the point of the pointer.
"""
from math import cos, sin, radians, pi

START=12.
LENGTH=405
SCALE=.168
CENTER=(1.925704,.12859)
GRID=6.18


def ease(t,lo,hi):
    a=min(1.,max(0.,(t-lo)/(hi-lo)))
    return a*a*a*(10+a*(-15.+6*a))


def span(t):
    # Width in units of a single screen. Meet the main travelling camera
    # at t=11.25 s with a nonzero derivative, settle after the reveal.
    u=max(0.,min(1.,(t-11.25)/3.25))
    return 333.+42.*(1.-(1.-u)**2.06)


def placement(t):
    f=ease(t,14.22,16.56)
    unit=GRID/(span(t)*9/16)
    unit+=(.01108-unit)*f
    dx,dy=0.,-.125*f
    return unit,(dx,dy)


def shoot(s,optics):
    import bpy
    import json
    import numpy as np
    from mathutils import Matrix,Vector
    from optics import kit
    optics.RIG_NAME="closing"
    optics.RIG=json.loads((optics.OUT/"closing.json").read_text(encoding="utf-8"))
    optics.ground(True)
    optics.macro()
    # The final image sees almost three times as much paper as the
    # development insert. Move the reflectors back at constant solid
    # angle to keep the floor outside their grazing half-space cutoff.
    for light in s.objects:
        if light.type=="LIGHT" and light.data.type=="AREA":
            factor=2.37
            light.location*=factor
            light.data.size*=factor
            light.data.size_y*=factor
            light.data.energy*=factor**2
    optics.camera(s,90,(0.,0.,.56))
    cam=s.camera
    cam.data.type="ORTHO"
    cam.data.dof.use_dof=False
    p,q,scales=[],[],[]
    for i in range(-1,LENGTH+1):
        t=START+i/60.
        unit,(x,y)=placement(t)
        h=SCALE/unit
        scales.append(h*16./9.)
        target=Vector((CENTER[0]*SCALE-x*h,-CENTER[1]*SCALE+y*h,.56))
        # Keep the production silhouette absolutely frontal throughout
        # the fusion. The lens then makes a slight three-dimensional orbit
        # so the whole reflection continues to travel until the mark rests.
        phi=ease(t,14.08,16.65)
        drift=sin(pi*ease(t,14.2,18.74))
        ax=radians(6.2*phi+8.2*drift)
        az=radians(-26.*drift)
        orient=Matrix.Rotation(az,4,"Z")@Matrix.Rotation(ax,4,"X")@Matrix.Rotation(-az,4,"Z")
        offset=orient@Vector((0.,0.,35.))
        p.append(list(target+offset))
        q.append(list(orient.to_quaternion()))
    kit.pose(cam,np.asarray(p),np.asarray(q))
    kit.bake(cam.data,"ortho_scale",scales)
    s.frame_start,s.frame_end=0,LENGTH-1
    return s
