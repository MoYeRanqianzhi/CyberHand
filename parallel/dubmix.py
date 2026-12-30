"""The contact pass and two print masters for All Hands.

All cues are picture frames. Separate the two sets of key events from the
common physical sounds so the edit suite can display identical music and
effects stems while each language has an exact performance of its own.
"""
from argparse import ArgumentParser
from math import pi,cos,sin,sqrt,tau
import json

import numpy as np
from scipy import ndimage

from timeline import (FPS,REEL,REELS,NATIVE,CACHE,BAR,EDITOR,read,ramp as curve)
from timbre import (R,F,Desk,AUDIO,readbus,record,window,unit,band,hz,
                    phase,bus,clock,ramp,traverse,resonator,LENGTH)
from score import HARM
from dub import trim,linked_peak
from codec_preview import seat_transients


def bubble(rack,note,scale=.85):
    """A small capillary plink. The neck closes and then the resonant
    frequency rises as the cavity shrinks. Use the same gesture on glass
    much lower in pitch for the final lock."""
    t=clock(.394*scale)
    f=hz(note)
    u=t/scale
    p=phase(f*(.67+.48*ramp(u,0,.049)+.33*ramp(u,.048,.12)))
    y=np.sin(p+.36*np.sin(p*2.))+.43*np.sin(1.96*p+.42)
    y+=.51*rack.air(t,2016,9800)*np.exp(-122.*u)
    y+=.23*np.sin(p*.501+.31)*np.exp(-u*12.)
    return unit(band(y*window(u,0,.0013,.21,.39)*np.exp(-23*u),196,12900))


def paper(rack,seconds,xy,pressure,times):
    """Brush fibre and the grain of the sheet are excited at different
    rates. Read pressure, speed and pan from the actual stroke table.
    Normalize before applying pressure to keep small pulls soft."""
    t=clock(seconds)
    u=t/seconds
    dt=np.maximum(1e-5,np.diff(times))
    speed=np.linalg.norm(np.diff(xy,axis=0),axis=1)/dt
    z=times[0]+u*(times[-1]-times[0])
    v=np.clip(np.interp(z,times[:-1],speed)/7,.02,2.7)
    radius=np.interp(z,times,pressure)
    size=np.clip((radius/28.)**.52,.084,1.)
    bearing=np.interp(z,times,xy[:,0])/960.-1
    air=rack.air(t,520,7400)
    fiber=rack.air(t,1750,12400)
    slip=phase(86+117*v)
    y=air*(.46+.19*np.sin(slip))+.141*fiber*(1.-.8*size)
    y+=.6*resonator(air,1160.,5)+.86*resonator(air,2300.,6.6)
    y+=rack.air(t,110,421)*(.291+.691*size)
    y+=.53*rack.air(t,226,2100)*np.exp(-t*86)
    # The ear should catch the first hairs landing and the end of a
    # stroke. The steady passage over saturated paper has less friction
    # than either. Avoid a white-noise bed under the opening phrase.
    nip=np.exp(-23*t)+.52*np.exp(-19*(seconds-t))
    # Change the fibre density at irregular intervals. A periodic gate
    # is conspicuous on the two long sweeps and resembles a motor.
    knots=np.linspace(0,1,max(9,round(seconds*23.7)))
    grain=np.interp(u,knots,rack.rng.uniform(.51,1.,len(knots)))
    gain=(.147+.77*size)*(.32+.63*v**.48)*(.51+.91*nip)*grain
    y=unit(y)*window(u,0,min(.64,.009/seconds),.835,1.)*gain
    return np.column_stack((y*np.sqrt(1.-bearing*.54),y*np.sqrt(1.+bearing*.54))).astype(F)


def aperture(rack,note,seconds,spread):
    """A pressure front, then radiating after-rings. The low centre
    follows the root. Each higher resonance has an increasingly wide
    arrival and its own decay so the last wave travels past both ears.
    """
    t=clock(seconds)
    u=t/seconds
    f=hz(note)
    p=phase(f*(1.+.196*np.exp(-14*t)+1.64*np.exp(-42*t)))
    thud=np.sin(p)+.64*np.sin(2*p+.39)+.34*np.sin(3*p+.228)
    thud+=.81*rack.air(t,127,610)*np.exp(-34*t)
    thud*=window(t,0,.003,seconds*.63,seconds)*np.exp(-4.12*u)
    y=np.column_stack((thud,thud))
    for j,rate in enumerate([3.,4.02,6.,9.02,12.11,17.9,25.04,39.9]):
        hit=.012+j*.021
        side=(-1)**j
        a=phase(f*rate*(1.+.036*np.exp(-4*t)+.0026*np.sin(t*12.51+j*.73)))
        r=np.sin(a+.31*np.sin(.5*a+.071*j))
        r+=.57*unit(resonator(rack.air(t,406,8101),rate*f,21+17*j))
        z=np.maximum(0,t-hit)
        r*=window(t,hit,hit+.013+j*.007,seconds*.61,seconds)*np.exp(-(2.24+j*.19)*z)
        pan=side*.978*spread*np.cos(3.*u+.57*j)
        y[:,0]+=r*(1.-pan)*(.386-.023*j)
        y[:,1]+=r*(1.+pan)*(.386-.023*j)
    return unit(band(y,42,17330))


class Foley(Desk):
    def __init__(self,seed=250304):
        super().__init__(seed)
        self.rand=self.rng
        self.notes=[]

    def cue(self,bus,n,x,level,pan=0.,wet=.14,repeat=0.):
        assert x.ndim==1 or not (wet or repeat)
        self.put(bus,n/FPS,x,level,pan,wet,repeat)
        self.notes.append((round(float(n),2),bus,len(x),round(float(level),4)))

    def click(self,n,gain=.172,pan=0.,mass=1.):
        self.cue("touch",n,self.rack.detent(mass),gain,pan,.132)

    def key(self,n,level=.133,pan=0.,kind=0,pitch=1.):
        self.cue("keys",n,self.rack.tap(kind,pitch),level,pan,.093)

    def light(self,n,note,level=.089,pan=0.,length=.47,wet=.32,repeat=.077,soft=.52):
        self.cue("edge",n,self.rack.glint(note,length,soft),level,pan,wet,repeat)

    def glide(self,start,stop,level=.12,pan=(-.8,.7),speed=1.,scrape=False,near=.35):
        d=(stop-start)/FPS
        x=self.rack.slip(d,speed) if scrape else self.rack.pass_by(d,speed,near)
        if scrape and d>1.:
            # Material moves over the desk at a distance before it
            # approaches the lens. Keep that sustained scrape behind the
            # first latch and let its upper bands open on approach.
            u=np.arange(len(x),dtype=F)/len(x)
            top=window(u,.24,.51,.52,.73)
            x=.42*band(x,134,2300)+.38*top*x
        self.cue("moving",start,traverse(x,*pan),level,wet=0.)

    def land(self,n,note=37,level=.146,pan=0.,mass=1.):
        self.cue("touch",n,self.rack.seat(note,mass),level,pan,.19)

    def spring(self,n,pan,level=.145,ratio=1.):
        # Soft attack, then a small positive latch once the part has come
        # to rest, like the two stages of a metal camera release.
        self.cue("touch",n,self.rack.detent(.91*ratio),level,pan,.085)
        self.cue("touch",n+2.65,self.rack.detent(1.42*ratio),level*.61,pan+.075,.123)

    def keyboard(self,lang):
        # Events include completed Chinese compositions, spaces that move
        # with English words and the four local Voice -> Send -> Stop cues.
        # Do not infer timing from how long a translated sentence looks.
        takes=read(NATIVE/"keys.json")
        for take in takes:
            which,id=take["name"].split("-")
            if which!=lang:continue
            at,length=EDITOR[id]
            assert len(take["frames"])==length
            last=-128
            for i,event in enumerate(take["frames"]):
                if "type" in event:
                    text=event["type"]
                    pause=i-last
                    h=max(0,min(1,(pause-1)/6))
                    pan=-.34+.41*i/length+.16*sin(i*2.71)
                    key=(0,4,0,1,4,2)[sum(map(ord,text))%6]
                    level=.132*(.63+h*.52)*self.rand.uniform(.79,1.155)
                    self.key(at+i,level,pan,key,1.-.062*h)
                    if id=="buy" and i<=114:
                        self.key(REEL["two"]+23+i,level*.61,.43+.12*pan,key,1.14)
                    if lang=="zh" and len(text)>1:
                        j=min(len(text),3)
                        for k in range(1,j):
                            self.key(at+i-k*2.76,level*.54,pan-.06*k,
                                     (key+k+1)%5,1.05)
                    last=i
                if "activate" in event:
                    assert event["activate"]=="Send"
                    self.spring(at+i,.53,.187,.89)
                    self.land(at+i,44,.121,.39,.74)
                    self.glide(at+i-1,at+i+24,.131,(.48,.89),1.56)
                if "attach" in event:
                    self.click(at+i,.151,-.33,1.3)
                    self.light(at+i,81,.081,-.25,.61)
                if "ultrahand" in event:
                    # Three tiny bright spots run across the actual rim.
                    for k,note in enumerate((74,77,81)):
                        x=self.rack.glint(note,.49,.81)
                        self.cue("edge",at+i+5+k*9,traverse(x,-.47,.59),.083-k*.011,wet=0.)
                    self.glide(at+i,at+i+65,.102,(-.81,.79),1.72)
                if "persistent" in event:
                    # One lap along the rim, as distinct from Ultrahand's
                    # three straight passes. Turn at the right-hand button
                    # and finish at the pointer without a second attack.
                    self.glide(at+i,at+i+35,.072,(-.66,.66),1.45)
                    self.light(at+i+32,81,.056,.62,.51,.2,.044,.84)
                    self.glide(at+i+32,at+i+68,.068,(.66,-.66),1.58)

    def typed(self,values,start,level=.119,center=0.,drift=.53):
        """Track the character count actually visible on the edit frame.
        Several characters written at once drive a single heavier key.
        """
        last=0
        for f,count in enumerate(values):
            if count>last:
                p=center+drift*(f/len(values)-.5)+self.rand.uniform(-.12,.12)
                k=int(self.rand.choice([0,1,2,4,4]))
                gap=f-previous if last else 7
                velocity=min(1.,.36+.171*gap)
                previous=f
                self.key(start+f,level*self.rand.uniform(.73,1.15)*velocity,
                         p,k,self.rand.uniform(.76,1.09))
            last=count


    def enter(self):
        # The optical fan opens around the wordmark, with the first
        # sights travelling on opposite sides of the centre channel.
        self.land(0,38,.17,mass=1.35)
        self.glide(-22,38,.228,(-.97,.78),1.7,near=.195)
        for i,f in enumerate([1,5,8,14,22,33,54,62,71,81,85,92]):
            p=(-1)**i
            self.glide(f-15,f+16,.116,(p*.95,-p*.76),.72+.11*(i%5),near=.32)
            if i in (0,2,3,8):
                self.light(f,[74,69,81,77,65,72][i%6],.068,p*.58,.78)
        self.glide(62,119,.196,(.52,-.88),.83,near=.22)
        for i,n in enumerate(REEL[k] for k in EDITOR):
            self.glide(n-6,n+19,.106,(-.73,.07),1.13,True)
            self.land(n+14,HARM[n//100][0]+12,.128,-.13,.74)
            self.click(n+17,.078,.27,1.53)
            # Use an individual pitched answer to Send. One gesture is
            # shared by each take, but the material of the next room is
            # already audible in its resonant tail.
            a,b=((69,74),(65,72),(63,67),(65,69))[i]
            self.light(n+129,a,.071,-.08,.53,.34,.059)
            self.light(n+133,b,.056,.28,.71,.306,.092)
        self.glide(208,255,.123,(.44,-.64),.682)
        self.glide(1814,1869,.154,(.61,-.45),1.37)
        self.glide(3916,3972,.146,(-.45,.76),.92)
        self.glide(5399,5443,.137,(.77,-.48),.79)

    def accents(self):
        # Isolate the four deep impacts and the three broken sweeps so
        # an added high-frequency cue cannot reseed other performances.
        from soundstage import Materials
        room=Materials(33261)
        for f,n,d,g in [(0,38,1.13,.188),(900,38,1.96,.224),(REEL['stage'],36,2.1,.253),
                        (REEL['made'],38,1.609,.192),(REEL['wall']+600,38,3.362,.359)]:
            self.cue("touch",f,aperture(room,n,d,.96),g,wet=0.)
        for n,k in [(900,69),(REEL['burst'],65),(REEL['crawl'],60),(REEL['wall'],71)]:
            # Small discontinuous fragments of a glass contact switch
            # sides, then resolve in a single clean downbeat.
            x=room.glint(k,.32,.52)
            for j,offset in enumerate([-33,-25,-19,-12.5,-9.375,-6.25,-3.125]):
                speed=1.03+j*.11
                pos=np.arange(0,round(R*(.068-.006*j)),step=speed)
                grain=np.interp(pos,np.arange(len(x)),x)
                grain*=ramp(pos,pos[-1],pos[-1]*.56)
                self.cue("edge",n+offset,grain,.067+j*.011,.63*(-1)**j,.128)

    def studio(self):
        # Each named stroke is heard once. The fine ink hatching inside
        # the sweep is intentionally not 7,000 individual button clicks.
        base=REEL["water"]
        with np.load(CACHE/"drawing"/"brushes.npz") as d:
            h,ends,xy,rad,t=(d[k] for k in ("hand","end","xy","radius","times"))
            starts=np.r_[0,ends[:-1]]
            for i,name in enumerate(h):
                if not name:continue
                a,b=starts[i],ends[i]
                dt=(t[b-1]-t[a])/FPS
                x=paper(self.rack,dt,xy[a:b],rad[a:b],t[a:b])
                g=.204 if name in ("red","blue") else .087
                if name.startswith("river"):g=.063
                if name in ("pupil","leaf","scale"):g=.132
                self.cue("paper",base+t[a],x,g,wet=0.)
        for j,(f,key) in enumerate([(253,62),(336,65),(412,77),(493,72),
                 (531,71),(568,74),(602,69),(687,76),(704,81),(779,77),(807,69)]):
            self.cue("touch",f,bubble(self.rack,key+(12 if j%2 else 0)),
                     .197 if f==704 else .106,.39*cos(.72*j),.31,.16)
        self.glide(262,356,.076,(.41,-.47),1.24,True)
        self.glide(349,440,.101,(-.53,.56),.77,True)
        self.glide(383,483,.147,(.39,-.82),.91)
        self.glide(483,566,.174,(.87,-.21),1.17,near=.26)
        # The scales appear in small ridges. Each one catches a little
        # more top light than the last, leaving space for the eye.
        for j in range(22):
            t=517+j*4.03+1.61*sin(j*2.)
            self.click(t,.042+.014*cos(j*.87),-.53+.94*j/22.,1.462-j*.023)
        self.glide(561,695,.153,(-.49,.58),.55,near=.31)
        self.cue("moving",645,self.rack.reverse_air(57/FPS,1.317),.082,.27)
        self.spring(704,.15,.118,1.19)
        self.light(704,81,.124,.26,1.19,.48,.263)
        self.cue("edge",707,self.rack.bowed(69,2.49,.46),.066,-.29,.63)
        self.glide(704,814,.147,(.41,-.64),.69,near=.193)
        self.cue("moving",844,self.rack.reverse_air(56/FPS,.714),.174,.03,.227)

    def cut(self):
        from conductor import CUES,lens
        from editdesk import LAND
        base=REEL["cut"]
        def bearing(x,f):
            u,v,k,*_=lens(f)
            return max(-.96,min(.96,(x-u)/985*k))
        self.cue("touch",899,self.rack.split(.765),.238,.06,.18)
        self.glide(885,971,.214,(-.63,.81),.675,near=.169)
        self.glide(957,1047,.173,(.83,-.54),1.27,near=.25)
        # Follow the two heavy strips under the microscope. The other
        # five arrive offset, in their actual order on the six tracks.
        for j,(role,(a,b,(x,y),*rest)) in enumerate(CUES.items()):
            tx,ty,w,h=LAND[role]
            start=bearing(x,a)
            end=bearing(tx+w*.5,b)
            gain=.231 if role in ("score","reel") else .149
            self.click(base+a,gain*.74,start,.97+.24*sin(j))
            self.glide(base+a+1,base+b,gain*.728,(start,end),.633+.19*(j%4),True)
            self.cue("touch",base+b-2.72,self.rack.split(1.31-.132*j),gain,end,.272)
            self.land(base+b,HARM[(base+b)//100][0]+12,gain,end,.91)
            self.spring(base+b+1,end*.88,gain*.7,.7+.21*(j%4))
        # Spools under tension. The teeth start to pass the head faster
        # as the camera traverses the tracks, then clear it at the grade.
        for i in range(39):
            f=1048+117*(1-(1.-i/39)**1.57)
            self.click(f,.058+.026*cos(i*.82),.86-1.76*i/39,1.49-.0149*i)
        self.glide(1088,1192,.207,(-.89,.97),1.269,near=.22)
        for j,n in enumerate([67,71,74]):
            f=1172+j*11
            self.cue("edge",f,self.rack.bowed(n,.69+j*.31),.078,-.52+.59*j,.36)
            self.light(f+14,n+12,.072,-.56+j*.51,.67)
        self.glide(1205,1315,.194,(.91,-.56),.46,near=.28)
        self.land(1300,35,.194,-.23,1.38)
        for i in range(33):
            j=i%11
            p=.83*sin(1.83*j+.42*i)
            self.click(1256+5.61*i+.83*cos(j),.039+.018*(j%3==0),p,.69+.21*(i%5))
        # A print inside another print. Replay the captured desk transient
        # through successively smaller loudspeakers, one beat apart. Keep
        # it causal without echoing the entire master through the monitor.
        n=1541
        for i in range(5):
            v=.149-.017*i
            lo,hi=105+i*118,10500-1760*i
            x=band(self.rack.split(.796+.211*i),lo,hi)
            self.cue("touch",n+25*i,x,v,.51*(-.49)**i,.21)
            self.glide(n-21+i*25,n+25+i*25,v,(.65-.11*i,-.61+.13*i),
                       1.+.163*i,near=.221)
            self.light(n+25*i,61+12*(i%2),.06-i*.005,.33*cos(i*1.74),.41,.12,.03)
        self.glide(1392,1461,.098,(.19,-.79),1.3,True)
        self.glide(1454,1557,.155,(-.57,.82),.67)
        self.glide(1625,1725,.176,(.15,-.28),.53,near=.22)

    def opening_night(self):
        from stagecraft import HANDS
        for i,k in enumerate((69,74,79)):
            n=REEL["read"]+17+i*52
            p=.64*(i-1)
            self.glide(n-28,n+16,.141,(-.68,p),1.09+.3*i)
            self.spring(n,p,.194,.964+.22*i)
            self.light(n+1,k,.107,p,.68)
            if i==0:
                self.cue("touch",n+.651,self.rack.split(1.42),.113,p,.24)
            elif i==1:
                # Bidirectional, nonverbal motion on the sound card.
                # The synthesized source recording is never put on a bus.
                for j in range(4):
                    self.cue("touch",n+7.6*j+2,bubble(self.rack,(74,79,71,69)[j],.59),
                             .072,-.44+j*.29,.29)
            else:
                for j in range(15):
                    self.click(n+2.23*j,.059,.74-j*.037,.69+.29*cos(j*.65))
        self.glide(1989,2067,.144,(.74,-.57),.67)
        # A soft, dry button and the lateral contraction are the only
        # sounds of recording. No synthesized speech or timer ticks.
        from speaking import BEGIN,SEND
        from reschedule import UPDATE,RELATIVE,VENUE
        from growth import X,LEFT,RIGHT
        from timeline import ease
        start=REEL["voice"]
        self.spring(start+BEGIN-3,.53,.191,.76)
        self.glide(start+BEGIN-1,start+42,.108,(.58,-.37),1.52)
        self.light(start+42,71,.059,-.35,.71,.361,.066)
        self.light(start+103,76,.055,.41,.94,.401,.121)
        self.spring(start+SEND-4,.04,.182,1.)
        self.cue("touch",start+SEND,bubble(self.rack,57,1.27),.116,-.059,.296)
        self.glide(start+186,start+241,.158,(.58,-.77),.737,near=.215)

        doc=REEL["sync"]
        self.land(doc,45,.13,-.17,.781)
        self.glide(doc+29,doc+119,.153,(-.52,.77),.75,near=.218)
        for j in range(12):
            # Match the four leads and two assistants per document.
            i,k=j//3,j%3
            p=(-.63,.68,-.55,.51)[i]+k*.051
            onset=doc+126+10*i+19*k
            self.click(onset,.083 if k else .147,p,.61+.22*k+.16*i)
            if not k:
                self.key(doc+UPDATE[i],.146,p,1,.87+i*.128)
                self.light(doc+UPDATE[i]+1,[67,72,76,79][i],.075,p,.47,.207)
        self.glide(doc+184,doc+249,.153,(-.62,.58),.91,True)
        for j,key in enumerate(("reminder","demo")):
            n=doc+RELATIVE[key]
            self.spring(n-10,.31,.151,.83+.27*j)
            self.land(n+3,[43,46][j],.119,.17,.52)
            self.light(n+3,[74,77][j],.076,.26,.77,.254,.12)
        self.click(doc+VENUE-10,.15,.093,.68)
        self.glide(doc+364,doc+418,.159,(.64,-.53),.774,near=.219)
        for j,n in enumerate((69,73,76,81)):
            self.light(doc+408+j*6,n,.073,.438*(-1)**(j+1),.39,.24,.054)
        self.glide(doc+446,doc+534,.184,(.477,-.65),.53,near=.21)
        self.cue("moving",doc+463,self.rack.reverse_air(62/FPS,.794),.124,.273)
        eight=REEL["eight"]
        self.land(eight,38,.192,mass=1.29)
        self.cue("edge",eight,self.rack.bowed(62,2.51,.744),.129,-.28,.468)
        self.cue("edge",eight+37,self.rack.bowed(69,2.44,.629),.109,.41,.401)
        self.glide(eight+51,eight+147,.123,(-.76,.658),.65,near=.22)
        self.light(eight+119,83,.095,.45,1.36,.437,.134)
        self.glide(eight+205,eight+269,.136,(-.27,.63),.784)
        for i,p in enumerate((-.36,.51)):
            n=REEL["guide"]+(55 if not i else 91)
            self.click(n,.203,p,.84)
            self.light(n,[76,71][i],.113,p,.71)
            self.land(n+2,38,.118,p,.73)

        # Play the workbook selection, the twelve actual joins of the
        # monotone interpolant, and the one mechanical release on the slide.
        desk=REEL["desk"]
        self.glide(desk-41,desk+28,.159,(.79,-.59),.74)
        for j in range(12):
            self.click(desk+12+2.64*j,.094-.003*j,-.61+.051*j,.83+.03*j)
        self.spring(desk+70,-.41,.176)
        grid=np.linspace(81,172,1025)
        pos=[LEFT+(RIGHT-LEFT)*ease(t,81,172) for t in grid]
        for i,(sample,n) in enumerate(zip(X,[55,59,62,64,67,69,70,74,77,79,81,84],strict=True)):
            t=np.interp(sample,pos,grid)
            self.light(desk+t,n,.097 if i in (0,11) else .059,-.61+i*.113,
                       .85 if i==11 else .41,.26,.059)
        self.spring(desk+194,-.17,.181)
        self.glide(desk+196,desk+262,.165,(-.44,.78),1.111,True)
        self.glide(desk+194,desk+279,.166,(-.54,.53),.624,near=.207)
        self.land(desk+262,36,.183,.33)
        self.light(desk+262,79,.095,.33,.86)
        # A granular spray. Arrival time, pan and intensity are computed
        # for each photographed cursor. Attenuate with distance so the
        # clusters do not become one wall of unmodulated broadband noise.
        burst=REEL["burst"]
        self.cue("moving",burst-19,self.rack.reverse_air(47/FPS,.89),.175,-.16)
        self.glide(burst-11,burst+108,.189,(-.65,.89),.659,near=.166)
        for a,b,i,ph,d,x,y,z,role in HANDS:
            p=max(-.94,min(.94,x/4371.))
            g=(.036 if i==0 else .021)*3917/(3917.+d)
            self.click(burst+a,g,-.37+.08*sin(ph),.63+.081*i)
            self.click(burst+b,1.53*g,p,.761+.142*i+.31*cos(ph))
            if i==0:
                key=HARM[int((burst+b)//BAR)][int(ph)%4+1]+12
                self.light(burst+b,key,g,p,.284,.22,.021)
        stage=REEL["stage"]
        self.glide(stage-106,stage+11,.226,(.84,-.19),.591,near=.204)
        self.spring(stage-38,.04,.191)
        self.cue("edge",stage-49,self.rack.bowed(67,2.36,.78),.103,-.22,.517)
        self.land(stage,36,.24,0.,1.39)
        for i in range(18):
            self.click(stage+i*2.19,.041,.76*cos(.5*i),.83+.4*sin(i*.38))
        self.glide(stage+37,stage+103,.154,(-.74,.39),1.09,True)
        self.light(stage+83,79,.082,.27,1.18)

    def shop(self):
        from shopping import COMMAND,RANK
        self.glide(4058,4127,.162,(-.37,.71),.791)
        self.land(4114,44,.139,.24)
        self.typed([round(len(COMMAND)*curve(n,3,58)) for n in range(59)],
                   REEL["run"],.153,-.16,.44)
        self.key(4177,.235,.34,2,.672)
        self.spring(4177,.54,.166)
        self.light(4177,75,.082,.48,.88)
        self.glide(4211,4294,.185,(.81,-.72),.628,near=.235)
        for i in range(96):
            rank=RANK[i]
            p=.86*((rank%12)/5.5-1.)
            self.click(4250+47+rank*.446,.036+.01*sin(i*1.72),p,.81+rank*.0079)
        # A ratchet leaves only three results. Each set of twelve blades
        # slides past in shorter strokes. The per-phone latches below use
        # the exact same 9-frame offsets as the browser state changes.
        for j,(t,n) in enumerate(zip([37,76,112,151],[60,67,70,74])):
            at=4250+t
            p=-.64+.414*j
            self.glide(at-23,at+13,.124,(-p,p),.94+.21*j,True)
            self.land(at,HARM[at//BAR][0]+12,.11,p,.73)
            self.light(at,n+12,.11,p,.67,.237,.111)
        self.glide(4387,4482,.157,(.72,-.49),.738)
        for j in range(3):
            p=.653*(j-1)
            self.land(4469+7*j,46+3*j,.114,p,.748)
            n=4574+9*j
            self.spring(n,p,.186,.93)
            self.light(n,(74,77,81)[j],.089,p,.559)
        self.glide(4602,4688,.167,(-.78,.67),.869)
        self.land(4687,44,.151,-.27)
        for j in range(3):self.click(4694+11*j,.124,-.26+.23*j,.688+.196*j)
        self.spring(4751,.318,.188,1.)
        for j,n in enumerate((65,70,74)):
            self.light(4751+5.5*j,n,.118,-.03+.14*j,.993,.392,.159)
        self.glide(4807,4883,.163,(.42,-.68),.79)
        self.land(4869,48,.144,-.44)
        self.land(4886,55,.156,.49)

    def models(self):
        from developer import on_film
        f=lambda n:on_film("models",n)
        self.glide(4961,5036,.166,(-.591,.84),.925)
        # Three arcing racks of glass with alternating contact pitches.
        for j,(a,n,count) in enumerate([(21,62,16),(151,67,17),(293,65,20)]):
            self.cue("edge",f(a),self.rack.bowed(n,2.04,.69),.092,.44,.464)
            for i in range(count):
                pan=.26+.58*sin(i*.54+.61*j)
                t=f(a+i*6.54)
                self.click(t,.047+.024*(i%3==0),pan,.81+.293*cos(i*.61))
                if not i%4:
                    self.light(t,n+12+(i//4*7)%12,.043,pan,.51,.26,.14)
            self.glide(f(a+79),f(a+141),.136,(.73,-.54),.684+.18*j)

    def development(self):
        from build import WRITING,write_count,LINES,proof
        from developer import on_film,local,SOURCES
        f=lambda n:on_film("rust",n)
        self.cue("edge",5554,self.rack.bowed(62,2.58),.105,-.28,.43,.122)
        self.cue("edge",5568,self.rack.bowed(69,2.05),.089,.61,.421)
        self.glide(5551,5684,.174,(.615,-.793),.477,near=.149)
        self.light(5655,76,.128,-.07,1.31,.477,.142)
        self.spring(5700,.08,.151)
        self.glide(5693,5764,.134,(.47,-.51),1.46,True)
        self.click(f(78),.186,-.224)
        self.key(f(119),.146,.31,2)
        # Character counts are sampled through the very same retime as
        # the visual crop. Keystrokes do not carry into the point probes.
        for num,(lo,hi) in WRITING.items():
            indent=len(LINES[num-1])-len(LINES[num-1].lstrip())
            a,b=round(f(lo)),round(f(hi))
            values=[max(0,write_count(local("rust",t),num)-indent) for t in range(a,b+1)]
            self.typed(values,a,.143,center=-.14,drift=.37)
            self.key(b+1.25,.14,.176,2,.785)
        self.glide(f(296),f(345),.147,(-.21,.54),1.207)
        for i,(t,p) in enumerate([(347,-.56),(370,.56)]):
            self.click(f(t),.176,p,.779)
            self.light(f(t),72+4*i,.092,p,.718,.381,.129)
        # The point probe's final photograph is the 40th native sample.
        self.spring(f(7229+39-SOURCES['rust'][0]),.077,.162)
        self.glide(f(486),f(532),.139,(.48,-.37),.881)
        a,b=round(f(511)),round(f(554))
        values=[round(len(proof()["command"])*curve(local("rust",t)-511,2,43))
                for t in range(a,b+1)]
        self.typed(values,a,.115,-.03,.38)
        self.key(f(556),.224,.13,2,.724)
        self.key(f(568),.145,-.29,4)
        self.click(f(578),.166,-.24)
        self.light(f(582),76,.14,.32,.951,.42,.185)
        self.light(f(588),81,.097,.21,.941,.42,.185)
        self.cue("edge",6137,self.rack.bowed(69,2.17,.55),.11,.39,.451)
        self.cue("edge",6160,self.rack.bowed(62,2.66,.655),.097,-.57,.41)
        self.glide(6112,6234,.177,(-.62,.83),.685,near=.196)
        self.glide(6284,6349,.174,(.64,-.48),1.04)
        self.land(6337,36,.149,mass=.87)
        self.glide(6408,6490,.121,(-.48,.28),.77,True)
        self.glide(6492,6571,.099,(.11,-.56),.91)
        # There is intentionally no contact on either GitHub button.

    def wall(self):
        # Acceleration of the dolly is perceptual. Early arrivals are
        # distinct large displays. At distance the same contacts merge
        # into an orbiting tonal cloud. Give the lock its own silence.
        start=REEL["wall"]
        for j,(a,b) in enumerate([(43,114),(71,148),(132,217),(181,277),(233,319),
                      (286,369),(347,441),(393,471),(421,503),(448,528),(493,586)]):
            s=(-1)**j
            self.glide(start+a,start+b,.136+.009*j,(-s*.88,s*.83),
                       .73+.359*sin(j*.81+.53),near=.199)
        for i in range(182):
            f=round(44+514*sqrt((i+.36)/182))
            side=self.rand.uniform(-.91,.91)
            mass=self.rand.uniform(.51,1.21)
            level=(.121-.076*i/182)*self.rand.uniform(.47,1.17)
            if i%7==0:
                chord=HARM[(start+f)//BAR]
                self.light(start+f,chord[1+i%5]+12,level*.53,side,.268,.18,0)
            else:self.click(start+f,level,side,mass)
        for i in range(2):
            self.cue("moving",start+351-i*111,self.rack.reverse_air(3.67+1.85*i,.66+.57*i),
                     .139+.033*i,(-1)**i*.47,.134)
        self.cue("edge",start+269,self.rack.bowed(62,4.64),.072,-.46,.48)
        self.cue("edge",start+394,self.rack.bowed(69,2.86),.079,.41,.48)
        self.land(7200,38,.317,mass=1.72)
        self.cue("touch",7197.37,self.rack.split(.639),.214,.139,.312)
        self.cue("touch",7201,bubble(self.rack,57,2.67),.153,-.29,.42)
        self.cue("edge",7203,self.rack.bowed(74,2.31,.58),.124,.47,.52,.19)
        self.glide(7244,7358,.211,(-.79,.74),.77,near=.228)
        for j,n in enumerate((74,81,78,69,76)):
            self.light(7252+17*j,n,.112-j*.015,-.41+.221*j,1.18,.556,.148)
        self.cue("edge",7282,self.rack.bowed(66,2.36,.45),.094,-.574,.628)
        self.glide(7361,7478,.127,(.39,-.27),.57,near=.33)
        self.land(7474,43,.117,0.,.796)
        self.light(7476,76,.074,-.15,1.91,.432,.051)
        self.light(7500,74,.066,.21,1.532,.49,.054)

    def finish(self,name):
        track=bus()
        for key,gain in (("touch",1.13),("paper",1.075),("keys",1.09),
                         ("edge",1.112),("moving",1.177)):
            if key in self.buses:track+=self.buses.pop(key)*gain
        assert not self.buses
        track+=self.room("hall",1.22 if name.startswith("key-") else 1.896)*.814
        record(name,band(track,36,17900))
        data=dict(frames_per_second=FPS,columns=["frame","bus","samples","gain"],
                  events=sorted(self.notes))
        (AUDIO/(name+".json")).write_text(json.dumps(data,indent=1),encoding="utf-8")
        print(name,len(self.notes),"events",flush=True)


def record_fx():
    s=Foley()
    for part in (s.enter,s.studio,s.cut,s.opening_night,s.shop,s.models,s.development,s.wall,s.accents):
        part()
        print(part.__name__,len(s.notes),"events so far",flush=True)
    s.finish("effects")
    for lang,seed in (("zh",35724),("en",46592)):
        stage=Foley(seed)
        stage.keyboard(lang)
        stage.finish("key-"+lang)


def mix(lang):
    music,beat,fx,keys=[readbus(k) for k in ("ensemble","beats","effects","key-"+lang)]
    # Give mechanical contacts a few milliseconds of high-mid space.
    # Both languages use the same physical stage and music. Only localized
    # key/selection interactions vary, including their side-chain envelopes.
    n=np.arange(LENGTH,dtype=F)*(FPS/R)
    peak=np.abs(band(fx+keys,276,7400)).max(axis=1)
    fast=ndimage.maximum_filter1d(peak,2661,origin=801)
    envelope=ndimage.uniform_filter1d(fast,899)
    space=np.clip(.46*(envelope-.028),0.,.163)
    music*=(1.-space)[:,None]
    beat*=(1.-space*.59)[:,None]
    fx*=(1.-.988*window(n,7158,7176,7197,7200))[:,None]
    raw=music+beat+fx+keys
    # Keep the near-field spaces distinctly quieter than the floor.
    # The input passes, waveform, price result and two samples of
    # the tip each get a small fader ride. Breathing room here preserves
    # the impact of a cut without pushing a limiter on every kick.
    for a,b,c,d,db in [(74,104,213,251,2.7),(290,345,553,601,1.51),
                      (1651,1703,1807,1889,2.9),(1890,1938,2114,2258,1.87),
                      (2507,2538,2642,2688,1.31),(3022,3092,3206,3275,1.32),
                      (3931,3968,4150,4196,2.36),(4666,4737,4984,5104,1.74),
                      (5292,5371,5550,5586,2.31),(5662,5731,5982,6034,1.99),
                      (6389,6449,6552,6602,2.72)]:
        i,j=a*800,d*800
        raw[i:j]*=(1.-(1.-10**(-db/20))*window(n[i:j],a,b,c,d))[:,None]
    raw*=(1.-.91*window(n,7167,7179,7199,7200))[:,None]
    # Leave a solid mono-compatible foundation and move the sides out
    # slightly during the two largest moves. Guard the cut at both ends.
    side=band((raw[:,0]-raw[:,1])*.5,161,15800)
    width=.094+.11*window(n,3504,3624,3750,3803)+.174*window(n,6656,6934,7203,7373)
    raw[:,0]+=width*side
    raw[:,1]-=width*side
    raw=band(raw,21,20300)
    raw*=window(n,0,.136,7559,7599.93)[:,None]
    # Preview through the AAC encoder without ever using a lossy
    # generation as the parent of a second encode.
    record("master-"+lang,seat_transients(trim(raw,target=-14.05),linked_peak))


if __name__=="__main__":
    ap=ArgumentParser()
    ap.add_argument("step",nargs="?",choices=["all","fx","mix","zh","en"],default="all")
    step=ap.parse_args().step
    if step in ("fx","all"):record_fx()
    for l in ("zh","en"):
        if step in ("all","mix",l):mix(l)
