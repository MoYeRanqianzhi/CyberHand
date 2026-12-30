"""Brush paths for the two koi. No finished image enters this process.

A pull consists of center positions, radii, color and time of deposition.
Roll the same curves into the pigment triangles, the cursor animation,
the nib contact tests and the individual swishes in the music. All units
are on a 1920 by 1080 sheet. Avoid screen-space masks on the painting:
they stop the leading edge from sharing its motion with the brush.
"""
from dataclasses import dataclass
from functools import lru_cache
import math
from pathlib import Path

import numpy as np
from scipy.interpolate import CubicSpline, PchipInterpolator
from PIL import ImageColor

from timeline import CACHE, mix, clamp, ease, ramp

# Wet, silk, dry, edge, metal, pool and soft underpainting. Each call
# deposits pigment along a trajectory, including the smallest flecks.
WET, SILK, DRY, PEN, GOLD, POOL, SOFT = range(7)
BRASS = "ebad3c"
WHITE = "fff8df"


@lru_cache(2048)
def rgb(s):
    return np.array(ImageColor.getrgb("#"+s))/255.


def vec(points):
    return np.asarray(points,dtype=float)


def unit(q):
    return q/np.maximum(np.linalg.norm(q,axis=-1,keepdims=True),.000001)


def normal(q):
    return np.stack((-q[...,1],q[...,0]),axis=-1)


def smooth(points,count,at=None):
    """A distance-parametric spline through the actual touch points."""
    points=vec(points)
    lengths=np.linalg.norm(np.diff(points,axis=0),axis=1)
    points=points[np.r_[True,lengths>.00001]]
    if len(points)<2:
        raise ValueError("Empty brush path")
    x=np.r_[0.,np.cumsum(np.linalg.norm(np.diff(points,axis=0),axis=1))]
    x/=x[-1]
    return CubicSpline(x,points,bc_type="natural")(np.linspace(0,1,count) if at is None else at)


@dataclass
class Mark:
    xy:np.ndarray
    radius:np.ndarray
    times:np.ndarray
    dye:np.ndarray
    alpha:float
    brush:int
    seed:float
    label:str
    # Identifies the hero holds that should linger on the page after lift.
    accent:bool=False

    def at(self,t):
        j=max(0,min(len(self.times)-2,np.searchsorted(self.times,t)-1))
        k=clamp((t-self.times[j])/max(.00001,self.times[j+1]-self.times[j]))
        return (*mix(self.xy[j],self.xy[j+1],k),mix(self.radius[j],self.radius[j+1],k))

    def strip(self):
        """One continuous pen ribbon. Edges exceed the nominal pigment
        diameter so capillary spread and dry hairs stay inside the mesh.
        Duplicate two degenerate strip corners between separate pulls.
        """
        n=len(self.xy)
        norm=normal(unit(np.gradient(self.xy,axis=0)))
        length=np.r_[0.,np.cumsum(np.linalg.norm(np.diff(self.xy,axis=0),axis=1))]
        edge=1.67 if self.brush in (WET,DRY,SOFT) else 1.30
        # xy, across, along, radius, time, progress, ink, dye, alpha, seed
        stripe=np.empty((n,2,15),np.float32)
        delta=norm*self.radius[:,None]*edge
        stripe[:,0,:2]=self.xy-delta
        stripe[:,1,:2]=self.xy+delta
        stripe[:,:,2]=[-edge,edge]
        stripe[:,:,3]=length[:,None]
        stripe[:,:,4]=self.radius[:,None]
        stripe[:,:,5]=self.times[:,None]
        stripe[:,:,6]=length[:,None]/max(.00001,length[-1])
        stripe[:,:,7]=self.brush
        stripe[:,:,8:11]=self.dye[:,None,:]
        stripe[:,:,11]=self.alpha
        stripe[:,:,12]=self.seed
        # The wet front projects half a nib past its center. Its speed
        # converts this spatial radius to time for a continuous round cap.
        speed=np.gradient(length)/np.maximum(np.gradient(self.times),1e-6)
        stripe[:,:,13]=speed[:,None]
        stripe[:,:,14]=self.times[0]
        a=stripe.reshape(-1,15)
        return np.vstack((a[0],a,a[-1]))


class Paper:
    def __init__(self):
        self.rng=np.random.default_rng(364140)
        self.marks=[]
        self.solo={}

    def add(self,pts,width,color,alpha,when,brush=WET,hand="",*,hero=False,steps=0,linear=False):
        """Pressure can be given as a single radius, an even sequence or
        nonuniform (distance, radius) controls. Never grow width behind an
        already deposited stroke. Ease the tip forward instead.
        """
        pts=vec(pts)
        n=steps or max(12,min(420,int(np.linalg.norm(np.diff(pts,axis=0),axis=1).sum()*.51)+2))
        if linear and len(pts)==n:
            xy=pts
        else:
            xy=smooth(pts,n)
        q=np.r_[0.,np.cumsum(np.linalg.norm(np.diff(xy,axis=0),axis=1))]
        q/=max(1e-8,q[-1])
        if np.isscalar(width):
            w=np.full(n,width)
        elif np.ndim(width)==2:
            a,b=vec(width).T
            w=PchipInterpolator(a,b)(q)
        elif len(width)==n:
            w=vec(width)
        else:
            w=PchipInterpolator(np.linspace(0,1,len(width)),width)(q)
        # Pigment brightness varies along the pull. A modest edge pressure
        # ripple breaks the perfectly parallel lines of the broad fan.
        seed=self.rng.uniform(0,1293)
        if brush in (WET,SILK,DRY):
            w*=1+.027*np.sin(18*q+seed)+.013*np.sin(55*q+seed*.87)
        if isinstance(color,str):
            dye=np.broadcast_to(rgb(color),(n,3))
        else:
            stops=np.array([rgb(s) for s in color])
            dye=np.stack([np.interp(q,np.linspace(0,1,len(color)),a) for a in stops.T],axis=1)
        t0,t1=when
        times=t0+(t1-t0)*(.22*q+.78*np.arccos(np.clip(1.-2*q,-1.,1.))/math.pi)
        mark=Mark(xy,np.maximum(.028,w),times,dye,float(alpha),brush,seed,hand,hero)
        self.marks.append(mark)
        if hand:self.solo.setdefault(hand,[]).append(mark)
        return mark

    def point(self,center,size,dye,a,t,brush=PEN,hand="",hero=False):
        # A bead is a short vertical press. The pressure spline describes
        # two semicircles and picks up enough salt to soften the edge.
        x,y=center
        q=np.linspace(-1.,1.,22)
        pts=np.stack((x+0*q,y+size*q),axis=-1)
        radius=np.sqrt(np.maximum(0.,1-q*q))*size
        return self.add(pts,radius,dye,a,t,brush,hand,hero=hero,steps=len(q),linear=True)

    def scatter(self,center,reach,count,scale,t,color=BRASS,brush=GOLD,alpha=.81):
        for _ in range(count):
            x,y=center+self.rng.normal(size=2)*reach
            u=self.rng.uniform(-math.pi,math.pi)
            r=scale*self.rng.lognormal(-.31,.78)
            if not -4<x<1924 or not -4<y<1084 or r<.17:continue
            v=vec([math.cos(u),math.sin(u)])*r*self.rng.uniform(.7,2.1)
            start=self.rng.uniform(*t)
            self.add([(x,y)-v,[x,y],(x,y)+v],[.05,r*.86,r,r*.75,.08],color,
                     alpha*self.rng.uniform(.48,1.),(start,start+1.66),brush,steps=6)

    def status(self,t):
        """A major gesture takes precedence over fast detail time-lapse.
        Interpolate lifts between pulls rather than jumping a label
        hundreds of pixels for a single frame between hatching passes.
        """
        result={}
        for name,marks in self.solo.items():
            options=[m for m in marks if m.times[0]<=t<=m.times[-1]]
            if options:
                active=max(options,key=lambda m:(m.accent,m.times[0]))
                result[name]=(*active.at(t),1.,True)
                continue
            prev=max((m for m in marks if m.times[-1]<t),key=lambda m:m.times[-1],default=None)
            nex=min((m for m in marks if m.times[0]>t),key=lambda m:m.times[0],default=None)
            a=prev.times[-1] if prev else -1000
            b=nex.times[0] if nex else 2000
            if b-a<=30:
                k=ramp(t,a,b)
                x,y,r=mix(vec(prev.at(a)),vec(nex.at(b)),k)
                result[name]=(x,y-53*k*(1.-k),r,.91,False)
            elif t-a<9:
                x,y,r=prev.at(a)
                result[name]=(x+1.2*(t-a),y-.8*(t-a),r,1-ramp(t-a,0,9),False)
            elif b-t<8:
                x,y,r=nex.at(b)
                result[name]=(x+1.3*(b-t),y+2*(b-t),r,ramp(t,b-8,b),False)
        return result

    def vertices(self):
        return np.concatenate([m.strip() for m in self.marks])

    def export(self):
        """Save vector sources and exact times as a portable drawing record."""
        fn=CACHE/"drawing"
        fn.mkdir(exist_ok=True,parents=True)
        cuts=np.cumsum([len(m.xy) for m in self.marks])
        np.savez_compressed(fn/"brushes.npz",end=cuts,xy=np.vstack([m.xy for m in self.marks]),
            radius=np.hstack([m.radius for m in self.marks]),color=np.vstack([m.dye for m in self.marks]),
            times=np.hstack([m.times for m in self.marks]),alpha=[m.alpha for m in self.marks],
            brush=[m.brush for m in self.marks],hand=[m.label for m in self.marks],
            seed=[m.seed for m in self.marks])
        return len(cuts),int(cuts[-1])
