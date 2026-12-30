"""Twin butterfly koi in vermilion, azurite and torn gold leaf.

The design curves are arranged head to tail. Each filament of the long
fins is swept from a shared base toward a different point on the trailing
edge. Scales are individual crescents tangent to the arched spine. Draw
the second fish with a different turn and markings, not a reflected sprite.
"""
from functools import lru_cache
from math import pi, cos, sin
import numpy as np
from scipy.interpolate import CubicSpline, PchipInterpolator

from strokes import (vec, unit, normal, smooth, mix, ramp, ease, Paper,
                     WET, SILK, DRY, PEN, GOLD, POOL, SOFT, BRASS, WHITE)

RED=("ed3e14","ad180a","f97820","6f160e","f8bc64","ec1611","502424")
BLUE=("006899","04385a","06a5aa","102b47","53b7b3","055482","15243b")
PAPER="fff7d9"


class Koi:
    def __init__(self,p,blue=False):
        self.p=p
        self.r=p.rng
        self.blue=blue
        self.main,self.low,self.fire,self.shade,self.pale,self.hot,self.dark=BLUE if blue else RED
        self.id="blue" if blue else "red"
        self.start=86 if blue else 3
        # Rightward and leftward swimmers balance their respective tails.
        points=([[696,625],[750,674],[852,760],[995,818],[1140,820],[1301,767],
                 [1425,727],[1517,745]] if blue else
                [[1227,493],[1196,437],[1104,349],[981,287],[842,257],[686,264],
                 [550,314],[453,309]])
        raw=smooth(points,150)
        length=np.r_[0.,np.cumsum(np.linalg.norm(np.diff(raw,axis=0),axis=1))]
        self.axis=CubicSpline(length/length[-1],raw)
        x=[0.,.022,.058,.102,.154,.206,.289,.39,.52,.63,.77,.9,.964,1.]
        w=[1.1,31,49,63,72,88,98,95,79,62,43,26,18,20]
        self.width=PchipInterpolator(x,np.array(w)*(.96 if blue else 1.02))

    def at(self,u,v=0):
        u=np.asarray(u)
        return self.axis(u)+normal(unit(self.axis(u,1)))*(self.width(u)*v)[...,None]

    def local(self,values):
        u,v=np.asarray(values).T
        return self.at(u,v)

    def pull(self,a,b,v,pressure,ink,alpha,when,brush=WET,role="",*,hero=False):
        x=np.linspace(a,b,max(20,int(abs(b-a)*337)))
        offset=v if np.isscalar(v) else CubicSpline(np.linspace(a,b,len(v)),v)(x)
        q=self.at(x,offset)
        radius=self.width(x)*(pressure if np.isscalar(pressure) else
                PchipInterpolator(np.linspace(a,b,len(pressure)),pressure)(x))
        return self.p.add(q,radius,ink,alpha,when,brush,role,hero=hero,steps=len(x),linear=True)

    def fins(self):
        p,r=self.p,self.r
        # Three trailing streams per tail. The caudal hinge and outer
        # contours differ, with a smaller middle lobe and several splits.
        root=self.at(1)
        if self.blue:
            tail=[
                ([root,[1599,765],[1665,739],[1743,656],[1785,638]],
                 [root,[1584,681],[1650,607],[1702,582],[1725,519]]),
                ([root,[1601,705],[1701,771],[1751,873],[1814,935]],
                 [root,[1578,814],[1630,886],[1712,917],[1808,922]]),
                ([root,[1588,719],[1661,720],[1727,744]],
                 [root,[1582,781],[1669,798],[1712,816]])]
        else:
            tail=[
                ([root,[340,290],[249,338],[199,395],[116,417]],
                 [root,[336,371],[302,444],[212,486],[159,557]]),
                ([root,[363,317],[274,264],[199,190],[74,182]],
                 [root,[381,245],[307,160],[186,141],[100,101]]),
                ([root,[380,345],[260,282],[169,268]],
                 [root,[352,307],[260,301],[204,268]])]
        for j,(a,b) in enumerate(tail):
            t=116+self.blue*51+15*j
            self.fan(a,b,t,j,thick=(j<2),tail=True)
        # The leading fin ray starts under the gill. Curve the lower
        # edge of each fan into its return stroke rather than a flat leaf.
        for j,s in enumerate((-1,1)):
            g=self.at(.211,.81*s)
            base=self.at(.249,.711*s)
            if self.blue:
                a,b=([[g,[776,878],[818,968],[909,1049]],
                      [base,[924,848],[947,936],[933,1011]]]
                     if s<0 else [[g,[929,609],[1021,632],[1123,574]],
                                  [base,[923,742],[1032,704],[1090,668]]])
            else:
                a,b=([[g,[975,480],[872,439],[772,512]],
                      [base,[921,329],[849,373],[782,410]]] if s<0 else
                     [[g,[1152,222],[1077,149],[1069,52]],
                      [base,[1026,211],[1004,136],[961,91]]])
            self.fan(a,b,190+29*self.blue+16*j,j+3,thick=True)
        # Pelvic and anal fins are smaller and translucent.
        for j,s in enumerate([-1,1]):
            a=self.local([(.542,.81*s),(.607,1.53*s),(.676,1.78*s),(.745,2.40*s)])
            b=self.local([(.587,.67*s),(.657,1.01*s),(.704,1.22*s),(.777,1.41*s)])
            self.fan(a,b,202+j*12+self.blue*32,5+j)

    def fan(self,a,b,t,j,thick=False,tail=False):
        p,r=self.p,self.r
        x=np.linspace(0,1,117)
        u,v=smooth(a,len(x)),smooth(b,len(x))
        axis=normal(unit(np.gradient((u+v)/2,axis=0)))
        streams=33 if tail else 20 if thick else 10
        for k in range(streams+1):
            q=k/streams
            start=t+q*(36 if tail else 19)
            lace=(.84+.145*cos(pi*q*2)+.028*sin(32*q)+r.uniform(-.038,.05))
            pts=mix(u,v,q)+axis*(np.sin(x*9+.52*j+q*5)*np.sin(pi*x)*(.5+q)*9)[:,None]
            n=max(36,min(len(x),round(len(x)*lace)))
            feather=pts[:n]
            w=r.uniform(.54,1.41)*(1.24 if tail else .86 if thick else .48)
            source=[self.low,self.hot,self.fire,self.pale] if k%4 else [self.dark,self.main,self.fire]
            if k%7==2:source=[self.main,self.pale,WHITE]
            # Reserve one lead ray on each fan. A trailing pass takes
            # over after the main body has reached the base of the tail.
            role=self.id if j==0 and k==0 else (
                ("blue-fin" if self.blue else "red-fin") if j in (1,3,5) and k==3 else "")
            p.add(feather,[2*w,5*w,8*w,6*w,3*w,.1],source,r.uniform(.31,.67),
                  (start,start+23 if tail else start+14),WET if k%3 else DRY,role,hero=bool(role))
            p.add(feather,[.38,1.08*w,.7*w,.18],self.low if k%3 else WHITE,
                  r.uniform(.35,.86),(start+1,start+(24 if tail else 16)),SILK)
            if k%6==0:
                p.add(pts[:min(117,n+8)],[.13,1.32,.34,.71,.03],BRASS,.87,
                      (start+22,start+(50 if tail else 41)),GOLD)
        # Long kite-like fin rays extend through the split trailing edge.
        for k in range(5 if tail else 2):
            q=r.choice([-.08,1.05])+r.uniform(-.16,.16)
            pts=mix(u,v,q)
            extra=pts[-1]+unit(pts[-1]-pts[-2])*r.uniform(15,70)
            p.add([*pts[::5],extra],[.68,1.41,1.15,.13],self.hot if k%2 else self.shade,.72,
                  (t+28+k,t+54+k),SILK)

    def body(self):
        p,r=self.p,self.r
        t=self.start
        # Three loaded pulls establish the whole form, from nose to tail.
        # The dominant brush gets a continuous, unobstructed first reveal.
        self.pull(.0,1,[0,.06,.052,-.072,0],[.25,.79,.85,.96,.98,.93,.67],
                  [self.low,self.hot,self.main,self.fire,self.low],.988,
                  (t,t+97),WET,self.id,hero=True)
        self.pull(0,1,[0,-.49,-.527,-.51,-.53,-.21],
                  [.01,.57,.55,.52,.47,.23],[PAPER,WHITE,"e1ddcb",self.pale,WHITE],
                  .969,(t+34,t+107),WET,"blue-silk" if self.blue else "red-silk")
        self.pull(0,1,[0,.74,.70,.57,.63,.27],[.001,.31,.43,.49,.44,.06],
                  [self.main,self.low,self.dark,self.main,self.hot],.926,(t+41,t+122),SILK,
                  "blue-edge" if self.blue else "red-edge")
        for j in range(23):
            start=t+r.uniform(73,110)
            v=r.uniform(-.9,.85)
            vs=v+r.normal(0,.071,5)
            c=[self.main,self.hot,self.low,self.pale,self.dark] if v>-.39 else [self.pale,WHITE,"add0cc"]
            self.pull(r.uniform(.009,.19),r.uniform(.69,.993),vs,
                      [.002,r.uniform(.046,.19),r.uniform(.05,.189),.001],
                      [r.choice(c),r.choice(c),r.choice(c)],r.uniform(.15,.57),
                      (start,start+r.uniform(19,59)),DRY)
        # Irregular lacquer islands. Vary the dorsal markings with the
        # anatomy instead of stamping copies across the painted bodies.
        for j,(u,v,size) in enumerate([(.057,.06,.31),(.126,-.14,.43),(.207,.16,.46),
                (.303,-.18,.38),(.45,.39,.41),(.536,.15,.43),(.717,-.06,.323),(.878,.24,.34)]):
            if self.blue:v=-v
            ink=[self.fire,self.hot,self.low,self.main,self.hot,self.low,self.main,self.hot][j]
            if self.blue and j in (1,3,6):ink="a2dece"
            for k in range(9):
                a=u+r.uniform(-.029,.02)
                b=a+r.uniform(.032,.132)
                y=v+r.uniform(-size,size)
                start=t+103+7*j+.87*k
                self.pull(max(.001,a),min(.998,b),[y,y+r.normal(0,.084),y+r.normal(0,.1)],
                      [.02,r.uniform(.057,.253),.21,.01],ink,r.uniform(.38,.81),
                      (start,start+14),WET)
        for j in range(2):
            side=-1 if j==0 else 1
            for k in range(6):
                q=side*r.uniform(.895,1.01)
                a,b=r.uniform(.003,.102),r.uniform(.57,.998)
                start=t+139+k*4
                self.pull(a,b,q+r.normal(0,.021,5),[.001,.018,.008,.023,.002],
                      [self.low,self.dark,self.hot] if side>0 else [self.dark,self.main,self.pale],
                      .68,(start,start+48),SILK)
        # A warm off-white blaze on the forehead connects the mouth to the
        # transition between gill plate and dorsal scales.
        for j in range(12):
            a=r.uniform(.001,.027)
            y=r.uniform(-.51,-.21)
            self.pull(a,r.uniform(.159,.277),[y*.63,y*.77,y,y+.15],
                      [.01,.115,.204,.048,.001],WHITE if j%3 else self.pale,
                      .65,(204+j*3,218+j*3),WET)

    def scales(self):
        p,r=self.p,self.r
        # Broken crescents follow the changing width of the body. The
        # offset every other row nests each scale between its neighbours.
        for i in range(29):
            u=.213+.0351*i-.000349*i*i
            if u>.969:break
            w=self.width(u)
            n=6 if u<.74 else 5 if u<.84 else 4
            for j in range(-n,n):
                start=247+4.2*i+abs(j)*4+self.blue*5
                v=(j+.47)/n+r.normal(0,.018)
                center=u+(.009 if j%2 else -.004)+.009*v*v
                span=.0164*(w/91.)**.65
                span2=.72/n*r.uniform(.86,1.12)
                pts=self.local([(center-.47*span,v-span2),(center+.26*span,v-.79*span2),
                                (center+.69*span,v-.21*span2),(center+.59*span,v+.33*span2),
                                (center+.27*span,v+.69*span2),(center-.64*span,v+span2)])
                if r.random()<.135:continue
                k=(w/85)**.62
                tone=r.choice([self.low,self.dark,self.main,self.hot])
                p.add(pts-vec([1.,.5]),[.12,4.8*k,6*k,4*k,.09],tone,r.uniform(.075,.296),
                      (start-17,start-9),WET)
                p.add(pts,[.06,1.35*k,1.46*k,.06],tone,r.uniform(.25,.734),
                      (start,start+6),SILK)
                gleam=r.random()
                metal=gleam>.463
                role=(("scale" if not self.blue else "ink") if j==0 and i%2==1 else
                      ("blue-row" if self.blue else "red-row") if j==-4 and i%2==0 else "")
                if gleam>.223:
                    p.add(pts+vec([.9,.6]),[.01,.66*k,1.27*k,.05],BRASS if metal else WHITE,
                          r.uniform(.26,.877),(start+.5,start+8.5),GOLD if metal else PEN,role)
                if r.random()>.78:
                    p.scatter(pts[2],[5.,3.],4,.821,(start+8,start+20),BRASS)
        # The dorsal sail is attached along the centerline. Each ray is a
        # continuous curve with a visible break at the outer edge.
        for i in range(41):
            u=.284+.0104*i
            k=sin(i/41*pi)**.61
            h=.43*k
            pts=self.local([(u,.04),(u+.03,.16+h*.2),(u+.102,.15+h*.85),(u+.143,.08+h)])
            t=342+i*1.21+self.blue*9
            p.add(pts,[.23,5.82*k,4.19*k,.06],[self.low,self.main,self.fire],.56,
                  (t,t+12),SILK)
            p.add(pts,[.08,1.09*k,.79*k,.12],BRASS if i%4==0 else WHITE,.63,
                  (t+4,t+17),GOLD if i%4==0 else PEN)
        self.pull(.249,.813,[0,.04,.08,-.02,.12],[.002,.026,.022,.002],
                  [self.dark,self.low,self.hot],.89,(357,406),DRY)
        self.pull(.264,.85,[0,.033,.055,-.035,.096],[.002,.016,.018,.002],
                  BRASS,.95,(370,411),GOLD,self.id)

    def face(self):
        p,r=self.p,self.r
        for side in [1,-1]:
            t=322+(1-side)*6+19*self.blue
            for j in range(5):
                pts=self.local([(.105,.97*side),(.128,.93*side),(.185,.73*side),
                                (.197,.45*side),(.18,.18*side)])
                pts=pts+vec([.69*j,-.857*j])
                p.add(pts,[.03,2.1,2.83,1.67,.01],[self.dark,self.low,self.fire],
                      .52,(t+j,t+21+j),WET)
            p.add(pts,[.01,1.96,1.83,.68,.06],BRASS,.89,(t+17,t+44),GOLD)
            # The outside eye is painted in macro. Both eyes have a wash,
            # a dark limbus, radial iris striae, a pupil and two reflections.
            eye=self.at(.081,.824*side)
            if side==1 and not self.blue:self.eye=eye
            lead=side==1 and not self.blue
            s=423 if lead else 367+side*6+self.blue*11
            iris=10.1 if side==1 else 9.72
            p.point(eye,16.4,self.shade,.73,(s-10,s+1),WET)
            p.point(eye,iris+3.2,self.dark,.987,(s-7,s+7),POOL)
            p.point(eye,iris,"e4921b" if not self.blue else "b9a063",.986,(s+1,s+12),GOLD)
            for j in range(61):
                x=j/61*2*pi
                v=vec([cos(x),sin(x)])
                p.add([eye+v*6,eye+v*r.uniform(10.4,14.5)],
                      [.08,r.uniform(.22,.79),.07],r.choice([self.low,self.dark,"fff395"]),.69,
                      (s+8+j*.16,s+11+j*.16),SILK)
            for rad,ink,delta in [(8.92,"101728",0),(6.94,"081325",3)]:
                p.point(eye+vec([-.68,.54]),rad,ink,1,(s+14+delta,s+26),POOL,
                        "pupil" if lead and not delta else "",lead)
            p.point(eye+vec([-3.72,-4.11]),2.47,"fffaf1",1,(s+28,s+32),PEN,
                    "pupil" if lead else "",lead)
            p.point(eye+vec([5.6,4.7]),1.32,"ffd99d",1,(s+34,s+37),PEN)
            arc=np.linspace(.36,5.6,40)
            outline=eye+(iris+2.68)*np.stack((np.cos(arc),np.sin(arc)),axis=1)
            p.add(outline,[.10,1.07,1.43,.21],BRASS,.95,(s+4,s+23),GOLD)
            # Barbels arc back from the lip, not from the eyes.
            root=self.at(.024,side*.673)
            basis=unit(self.axis(0,1))
            away=normal(basis)*side
            wh=[root,root+away*24-basis*15,root+away*50-basis*6,
                root+away*58+basis*31,root+away*67+basis*63]
            p.add(wh,[1.7,1.39,1.03,.08],[self.dark,self.main],.956,(t+20,t+54),SILK)
            p.add(wh+away,[.21,1.18,.52,.04],BRASS,.872,(t+27,t+56),GOLD)
            p.point(self.at(.047,.49*side),2.83,self.dark,.872,(t+17,t+23),WET)
        lips=self.local([(.026,-1.),(.009,-.82),(.005,-.28),(.006,.37),(.011,.85),(.023,1.)])
        p.add(lips,[.15,1.36,3.22,1.84,.02],self.shade,.96,(354,381),PEN)
        p.add(lips+vec([.56,-1.]),[.04,.85,1.67,.36,.07],BRASS,.9,(361,389),GOLD)
        for a in [(.13,.55),(.292,-.4),(.531,.32)]:
            p.scatter(self.at(*a),[19,12],33,1.22,(362,408))

    def build(self):
        self.fins()
        self.body()
        # Feather the caudal peduncle into the root of both tail lobes.
        # The original independent sweeps had a sharp vertical seam.
        root=self.at(1.)
        forward=unit(self.axis(1.,1))
        side=normal(forward)
        for j in range(31):
            k=j/15.-1.
            a=self.at(.899+.045*sin(j*3.1),k*.83)
            b=self.at(.972,k*.76)
            z=root+forward*(63.+31.*sin(j*1.55))+side*(k*35.+2*sin(j))
            t=201+j*1.43+27*self.blue
            self.p.add([a,b,root+side*(12.5*k),root+forward*23+side*(16.*k),z],
                    [.12,4.6,4.87,2.53,.09],[self.hot if k<0 else self.shade,self.main,self.fire],
                    .68,(t,t+22),DRY if j%2 else WET)
            if j%6==0:
                self.p.add([a,b,root+side*(12.5*k),z],[.13,.76,.61,.02],
                           BRASS,.74,(t+6,t+35),GOLD)
        self.scales()
        self.face()


@lru_cache(1)
def work():
    from pond import wash, leaves, current
    page=Paper()
    wash(page)
    leaves(page)
    a,b=Koi(page),Koi(page,True)
    page.bands=[("pond",len(page.marks))]
    a.build()
    page.bands.append(("red",len(page.marks)))
    b.build()
    page.bands.append(("blue",len(page.marks)))
    current(page)
    page.bands.append(("ring",len(page.marks)))
    page.eye=a.eye
    return page
