"""One uninterrupted move from painting to production to another job.

The film in the program monitor is physically read back from earlier
film frames. There is no flat picture of nested windows. Each level
has its own shutter, meters, grade, playing picture and moving hands.
"""
from math import sin,cos,pi,atan2,hypot
import moderngl as gl
import numpy as np
from timeline import (CACHE, ROOT, HERE, REEL, read, master_frame,
                      mix,ease,ramp,window,clamp)
from camera import picture, shader, linear
from editdesk import LAND,suite
from conductor import (CUES,carry,crew,assistants,lens,monitor,timecode,
                       controls,spindle,editpoints)

ACCENT="#65fce2"
BRIGHT="#f7fbff"
RED="#ff803e"


# The fourth aperture in the moving tunnel is the first view of the next
# desktop. Project its own 4K plate all the way to the lens instead of
# enlarging a four-times filtered miniature. Coordinate conventions, handed-
# ness, centre and depth match the production camera's plane.vert.
PORTAL="""
#version 430
uniform mat3 gate;
out vec2 uv;
out vec2 pos;
out float depth;
void main() {
    uv=vec2(gl_VertexID&1,gl_VertexID>>1);
    pos=uv-.5;
    depth=0.;
    vec3 p=gate*vec3(uv,1.);
    gl_Position=vec4(2.*p.xy-p.z,0.,p.z);
}
"""


def aperture(f):
    x,y,zoom,yaw,pitch,bank,_,_,d=lens(f)
    h=np.array([[912.,0.,504.-x],[0.,513.,86.-y],[0.,0.,0.]])
    for angle,i,j in [(yaw,0,2),(pitch,1,2),(bank,0,1)]:
        h[i],h[j]=h[i]*cos(angle)-h[j]*sin(angle),h[i]*sin(angle)+h[j]*cos(angle)
    h[2,2]+=d
    h[0]=h[2]*.5+h[0]*(d*zoom/1920)
    h[1]=h[2]*.5+h[1]*(d*zoom/1080)
    return h/d


def tunnel(t,number):
    h=aperture(t)
    for _ in range(3):
        number=monitor(number)-900
        assert number>=0
        h=h@aperture(number)
    return h


class Suite:
    def __init__(self,c):
        self.lib=c.lib
        self.base=suite(c.lang,c.proof)
        self.log=read(self.base/"suite.json")
        assert self.log["layout"]==c.proof
        self.meters=np.array(self.log["meters"])
        self.takes={}
        self.pg=p=c.ctx.program(vertex_shader=shader("plane.vert"),
                   fragment_shader=(HERE/"grading.frag").read_text(encoding="utf-8"))
        p["previous"]=0
        p["pdf"]=c.w/1920
        p["box"]=960,342.5,912,513
        p["move"]=0.,0.,0.,0.
        self.monitor=c.ctx.vertex_array(p,[])
        self.portal=g=c.ctx.program(vertex_shader=PORTAL,
                    fragment_shader=(HERE/"grading.frag").read_text(encoding="utf-8"))
        g["previous"]=0
        g["pdf"]=c.w/1920
        g["exposure"]=0.,0.,0.,0.
        g["balance"]=0.,0.,0.
        self.pass_through=c.ctx.vertex_array(g,[])

    def fly(self,c,t):
        h=tunnel(t,c.index-900)
        self.portal["gate"].write(np.ascontiguousarray(h.T,np.float32))
        c.lib.get(master_frame(c.lang,1700)).use(0)
        self.pass_through.render(gl.TRIANGLE_STRIP,vertices=4)

    def plate(self,c,i):
        def readback():
            file=master_frame(c.lang,i)
            if c.proof and i>=900 and i<1700:
                # Proof frames live apart from the masters. The reduced
                # study can safely rehearse a loop in chronological order.
                file=CACHE/"study"/c.lang/f"{i:05}.png"
            if c.proof and not file.exists():
                c.uncut.add("monitor")
                file=master_frame(c.lang,899)
            data=picture(file)
            if not c.proof:
                assert data.shape==(2160,3840,3)
            return data
        return self.lib.play("playback",i,readback)

    def frame(self,c,t):
        n=monitor(c.index-900)
        tex=self.plate(c,n)
        p=self.pg
        for k in ("camera","tilt","focal"):
            p[k]=c.p[k].value
        x,y,temp,luma,sat=controls(t)
        power=window(t,26,79,320,382)
        p["exposure"]=(temp-1696)*.00054*power,(luma-1696)*.0023*power,\
                      (sat-1696)*.003*power,(241-y)*.0024*power
        xyz=[spindle(t,i) for i in range(3)]
        p["balance"]=[(v-547)*.00046*power for u,v in xyz]
        tex.use(0)
        self.monitor.render(gl.TRIANGLE_STRIP,vertices=4)

    def reference(self,c,t):
        # The time ruler and meters sample the playback bus at the time
        # shown in the monitor, including the fast-rewind movement.
        h,m=divmod(monitor(c.index-900),60)
        stamp=f"00:{h//60:02}:{h%60:02}:{m:02}"
        for i,ch in enumerate(stamp):
            c.text(499+i*9.6,620,ch,14.8,ACCENT,551,"c","mono",d=6)
        f=round(timecode(t))
        x=160+15.75*timecode(t)/60
        c.line(x,704,x,1056,RED,1.38,z=.9)
        c.box(x,706,10,12,RED,r=1.2,z=1)
        c.box(x,711,7.4,7.4,RED,rot=.785,z=1)
        for i in range(2):
            power=self.meters[i,max(0,f-5):f+1]
            level=clamp(power.mean()*.81+power[-1]*.19)
            low=min(230,308*level)
            mid=min(56,308*level-low)
            peak=max(0,308*level-low-mid)
            x=1875.5+i*14
            c.box(x,1049-low*.5,6,low,ACCENT)
            if mid>.05:c.box(x,1049-low-mid*.5,6,mid,"#ffcc59")
            if peak>.05:c.box(x,1049-low-mid-peak*.5,6,peak,"#ff6956")
            c.box(x,1049-308*power.max(),7,2,BRIGHT)
        # A white line is a local gain envelope, a diamond a time key.
        trim,split,y,fade=editpoints(t)
        c.line(901,923,1033,923,BRIGHT,1)
        c.line(1033,923,1132,y,BRIGHT,1.1)
        c.line(1132,y,1231,923,BRIGHT,1.1)
        c.line(1231,923,1402,923,BRIGHT,1)
        for u,v in [(1033,923),(1132,y),(1231,923)]:
            c.box(u,v,5,5,BRIGHT,rot=.785)
        c.line(split,944,split,993,"#101823",2.4)
        c.line(split+2,946,split+2,990,ACCENT,1.28)
        c.box(split,949,7,6,ACCENT,r=1)
        # A running opacity trim and pair of crossing transition handles.
        c.box((trim+741)*.5,791,max(.1,trim-741),49,"#454073",r=3)
        c.line(741,812,trim,773,"#d9cbff",1.4)
        c.line(741,773,trim,812,"#aca4e8",1.1)
        c.box(trim,791,4,48,ACCENT,r=2)
        c.box(fade,861,33,70,"#233860",a=.69,r=3)
        for s in [-1,1]:c.line(fade-15,861+29*s,fade+15,861-29*s,BRIGHT,.97)
        c.line(fade,829,fade,893,ACCENT,1.1)

    def strips(self,c,t):
        def level(tag):
            return carry(t,tag)[-1]
        for tag in sorted(LAND,key=level):
            start,stop,*_=CUES[tag]
            if t<start:continue
            x,y,w,h,ax,ay,z=carry(t,tag)
            a=ramp(t,start,start+4)
            reveal=window(t,start,start+8,stop+6,stop+25)
            activity=window(t,start,start+12,stop-15,stop)
            if t<stop:
                u,v,b,d=LAND[tag]
                # Show a muted print of the expected footprint. The
                # translucent film, rather than an empty rectangle, lets
                # the viewer anticipate which clip goes into each track.
                c.layer(self.base/(tag+".png"),u+b*.5,v+d*.5,b,d,r=4,a=activity*.22)
                c.box(u+b*.5,v+d*.5,b,d,ACCENT,r=4,stroke=1.2,a=activity*.29)
            # Clip at the moving right-hand edge while laying out music
            # or dissolves. This preserves the glyph and waveform scale.
            uv=(0,0,w/LAND[tag][2],1) if tag in ("score","dissolve") else (0,0,1,1)
            c.layer(self.base/(tag+".png"),x,y,w,h,uv=uv,z=z,r=4,
                    a=a,gloss=activity*.46,shadow=activity*12)
            if reveal>.001:
                c.box(x,y,w,h,ACCENT,r=4,z=z+.3,stroke=1.54,a=reveal)
                c.box(x,y,w-2,h-2,ACCENT,r=4,z=z+.4,a=.08*reveal)
                # The clip locks on the beat. The ruler and adjacent media
                # receive a single vertical glint, never a looping pulse.
                flash=window(t,stop-4,stop,stop+1,stop+11)
                if flash:
                    c.line(x-w/2,696,x-w/2,1056,ACCENT,1.25,a=.83*flash)
                    c.line(x+w/2,696,x+w/2,1056,ACCENT,.97,a=.53*flash)

    def grade(self,c,t):
        k,v,temp,contrast,sat=controls(t)
        for i,x in enumerate((temp,contrast,sat)):
            y=392+i*33
            c.dot(x,y,6.4,BRIGHT,shadow=2)
            value=round((x-1696)/2)
            c.text(1854,y,f"{value:+}",12.4,BRIGHT,570,"r","mono",d=6)
        for i in range(3):
            x,y=spindle(t,i)
            c.dot(x,y,5.6,BRIGHT,stroke=1.7,shadow=1)
        # Piecewise cubic through the actual mouse position with a
        # continuous slope either side of the dragged curve knot.
        prev=None
        for j in range(37):
            s=j/36
            x=1485+403*s
            v0=(k-1485)/403
            u=s/v0 if s<v0 else (1-s)/(1-v0)
            y=332-182*s+(v-332+182*v0)*ramp(u)
            if prev is not None:c.line(*prev,x,y,BRIGHT,1.37)
            prev=x,y
        for x,y in [(1485,332),(k,v),(1888,150)]:c.dot(x,y,3.52,BRIGHT)

    def perform(self,c,t):
        self.strips(c,t)
        self.reference(c,t)
        self.grade(c,t)
        for role,x,y,a,h in assistants(t):
            # The first row now reads clearly over photographic clips
            # on a small display. Preserve the tip and the low z-order
            # so the principal hands still hold the nearest plane.
            k=(1.98+.17*cos(x*.034+y*.009))*(.76+.24*a)
            c.pointer(x,y,k,role,hit=h/60,badge=False,a=a,z=1.75)
            if h<14:
                c.dot(x,y,5+1.25*h,ACCENT,stroke=1.11,a=a*(1.-h/14))
        for role,x,y,z,a,h,badge in sorted(crew(t),key=lambda p:p[3]):
            if a<.001:continue
            down=window(h,0,3,5,12)
            k=1.96-.84*window(t,76,111,311,362)+.17*window(t,359,405,619,653)
            if not badge:k*=.85
            c.pointer(x,y,k*(1.-.1*down),role,hit=h/60,badge=badge,a=a,z=z)
            if h<16:c.dot(x,y,5+.84*h,BRIGHT,stroke=1.13,a=(1-h/16)*a*.88,z=z)


def edit(c):
    if not hasattr(c,"suite"):c.suite=Suite(c)
    desk=c.suite
    t=c.n-900
    c.start(base="#c2d4f5",shine=.66,still=.65,soft=2.9,scale=1.17)
    c.camera(*lens(t))
    if t<695:
        c.glass(960,540,1965,1125,46,thickness=23,dye=.17,shadow=89,frost=18,z=-15)
    c.layer(desk.base/"desk.png",960,540,1920,1080,r=20)
    desk.frame(c,t)
    if t<717:desk.perform(c,t)
    # Copy lives in the studio surround. It can never be mistaken for
    # application chrome or for a measured number of parallel inputs.
    c.camera()
    a=window(t,373,402,580,611)
    if a:
        c.text(960,85+22*(1-a),c.L("剪辑、配乐、调色，同时动手。","Edit. Score. Grade. All at once."),
            c.L(55,56),"#102141",655,a=a,defocus=4*(1-a))
    # Each trip through the screen peels off a level. The back of the last
    # screen is already lit by the next desktop, at exactly its first frame.
    if t>=650:desk.fly(c,t)
