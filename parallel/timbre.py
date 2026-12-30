"""Voices and mixing desk used only for the 144 BPM cut.

One frame is 800 samples. Acoustics come from modal excitation and from
individual CC0 string notes in the project's local instrument collection.
No other score, melodic material, performance or online audio is used.
Stereo samples retain their ambience. Programmatic sources are rendered
dry, then recorded through a common set of early reflections and room.
"""
from functools import lru_cache
from math import tau,pi,cos,sin
from fractions import Fraction

import numpy as np
from scipy import signal
import soundfile as sf
from pyloudnorm import Meter

from timeline import RATE as R,FRAMES,SAMPLES,BEAT as PULSE,BAR,FPS,HAND,CACHE
from resonance import (Rack,clock,hz,unit,band,phase,ramp,F,limit_saw,resonator)
from music import put_at
from soundstage import Materials,traverse

B=PULSE/FPS
D=BAR/FPS
LENGTH=SAMPLES
AUDIO=CACHE/"sound"
METER=Meter(R)
assert B*R==20000 and D*R==80000 and LENGTH==6_080_000
SINGLES=HAND/"assets"/"instruments"


def record(name,y):
    assert y.shape==(LENGTH,2) and np.isfinite(y).all()
    AUDIO.mkdir(exist_ok=True,parents=True)
    sf.write(AUDIO/(name+".wav"),y,R,subtype="FLOAT")
    print(name,"LUFS",round(METER.integrated_loudness(y),2),
          "sample peak",round(float(abs(y).max()),4),flush=True)


def bus():
    return np.zeros((LENGTH,2),dtype=F)


def readbus(name):
    a,sr=sf.read(AUDIO/(name+".wav"),dtype="float32")
    assert a.shape==(LENGTH,2) and sr==R
    return a


def window(t,a,b,c,d):
    return ramp(t,a,b)*ramp(t,d,c)


def mono(data):
    return data if data.ndim==1 else data.mean(axis=1)


def scale_pan(y,pan):
    if y.ndim==1:return y
    # Keep the ambience but pan the main arrival. This makes unison
    # double-tracking significantly less sensitive to a mono downmix.
    ang=(max(-1,min(1,pan))+1)*pi/4
    ctr=(y[:,0]+y[:,1])*.5
    side=(y[:,0]-y[:,1])*.403
    return np.column_stack([ctr*cos(ang)+side,ctr*sin(ang)-side]).astype(F)


class Desk:
    def __init__(self,seed):
        self.seed=seed
        self.rack=Materials(seed)
        self.rng=np.random.default_rng(seed+13)
        self.sends={}
        self.buses={}

    def channel(self,name):
        if name not in self.buses:self.buses[name]=bus()
        return self.buses[name]

    def put(self,name,start,x,level,pan=0,wet=.12,echo=0,send="hall"):
        # Mono levels use a constant-power centre. Pre-panned stereo
        # sweeps and mounted microphones bypass this pan law.
        y=self.channel(name)
        put_at(y,start,x,pan,level)
        if wet:
            if send not in self.sends:self.sends[send]=np.zeros(LENGTH,dtype=F)
            z=round(R*start)
            lo=max(-z,0)
            hi=min(len(x),LENGTH-z)
            if hi>lo:self.sends[send][lo+z:hi+z]+=mono(x[lo:hi])*float(wet*level)
        if echo:
            # The delays are respectively a dotted eighth and a dotted
            # quarter. Each reflection has its own surface and bearing.
            dry=band(mono(x),248,7900)
            put_at(y,start+B*.75,dry,.64-.29*pan,level*echo)
            put_at(y,start+B*1.5,band(dry,398,4200),-.76,level*echo*.47)

    def room(self,name,sec):
        ir=self.rack.room(sec)
        out=bus()
        if name not in self.sends:return out
        for j in range(2):
            out[:,j]=signal.oaconvolve(self.sends[name],ir[:,j])[:LENGTH]
        return band(out,162,10600)


@lru_cache(84)
def voice(name,key):
    """One isolated instrumental note, repitched with a polyphase FIR."""
    files=sorted(SINGLES.glob(name+"-*.wav"))
    pitch=lambda f:int(f.stem.rsplit("-",1)[1])
    f=min(files,key=lambda f:abs(key-pitch(f)))
    data,rate=sf.read(f,dtype="float32")
    assert rate==R
    if pitch(f)!=key:
        step=Fraction(2**((pitch(f)-key)/12)).limit_denominator(512)
        data=signal.resample_poly(data,step.numerator,step.denominator,axis=0)
    return unit(data)


def bow(key,sec,pan,spiccato=False):
    y=voice("spiccato" if spiccato else "cello" if key<61 else "violin",key)
    width=min(len(y),round((sec+(.116 if spiccato else .255))*R))
    t=np.arange(width,dtype=F)/R
    fade=ramp(t,t[-1],min(width/R*.56,sec) if not spiccato else min(width/R*.63,sec))
    return scale_pan(y[:width]*fade[:,None],pan)


def hammer(instrument,note,duration,pan):
    # The cut at a rest must preserve the early reflections from a
    # struck bar or piano string. A hard gate would mask the next attack.
    x=voice(instrument,note)
    width=min(len(x),round((duration+.28)*R))
    t=np.arange(width,dtype=F)/R
    tail=ramp(t,t[-1],min(.67*t[-1],duration))
    return scale_pan(band(x[:width]*tail[:,None],79,9600),pan)


def struck_skin(r,variation):
    """A tight drum with two independently excited heads. Most energy
    is carried by the cavity at 170–410 Hz. Additional air is confined
    to the short wire response and three off-centre wooden contacts.
    """
    t=clock(.324)
    f=(172.,194.,162.,226.)[variation]
    p=phase(f+192*np.exp(-61*t)+31*np.exp(-25*t))
    head=np.sin(p)*np.exp(-21*t)+.49*np.sin(p*1.665+.57)*np.exp(-31*t)
    head+=.36*np.sin(p*2.36+.6)*np.exp(-42*t)
    wood=r.air(t,577,4200)
    wire=r.air(t,2370,11300)
    y=head+.229*wire*(.65+.35*np.cos(231*t))*np.exp(-21*t)
    for delay,depth in [(0.,.52),(.012,.137),(.024,.26)]:
        u=np.maximum(0,t-delay)
        y+=depth*wood*ramp(t,delay,delay+.00042)*np.exp(-81*u)
    return unit(band(np.tanh(y*1.1),117,12750)*window(t,0,.00048,.211,.324))


@lru_cache(60)
def horn(note,duration,bloom):
    """Breath-driven low brass. Sharper lip pulses expose progressively
    higher modes in the bell as pressure rises. The body is asymmetric
    and deliberately kept away from the kick and sub-bass.
    """
    t=clock(duration+.324)
    f=hz(note)
    pressure=.16+.84*ramp(t,0,duration*.8 if bloom else .082)
    trem=.0035*np.sin(t*tau*4.1)*ramp(t,0,.41)
    p=phase(f*(1.-.053*np.exp(-43*t)+trem))
    x=np.sin(p+.18*np.sin(p))
    for k in range(2,min(27,int(12500/f))):
        ring=.64+.77*np.exp(-((k*f-730)/291)**2)
        a=ring*np.exp(-k/(1.29+6.4*pressure))
        x+=a*np.sin(k*p+.16*k+.105*np.sin(t*5.2+.46*k))
    y=np.tanh(.79*x)*pressure*window(t,0,.073,duration-.023,duration+.32)
    return unit(band(y,84,5780))


@lru_cache(112)
def keylight(note,beats,edge=1.,fall=0.):
    """A brushed metallic ribbon coupled to a clean oscillator.

    An initial broad flash contracts to a fine sustained tone. Modal
    groups move by a few cents in contrary directions with the release.
    A pressure-dependent octave beneath the body carries over small
    loudspeakers without doubling the conspicuous high transients.
    """
    f=hz(note)
    stay=beats*B
    t=clock(stay+.341)
    env=window(t,0,.0021,stay,stay+.335)
    strike=np.exp(-32*t)
    p=phase(f*(1.+.033*np.exp(-t*132.)+fall*ramp(t,.035,stay*.88+.04)))
    crystal=np.zeros_like(t)
    for j,(ratio,g,loss) in enumerate([(1,1,2.55),(1.003,.43,3.1),(2.001,.34,6.3),
                                   (2.922,.096,17.),(4.782,.18,36.),(7.307,.105,63.)]):
        if f*ratio>16400:continue
        a=t*tau*(ratio*f)
        modulation=(.11+.37*strike)*edge*np.sin(t*f*tau*1.5+.17*j)
        crystal+=np.sin(a+.33*j+.37*strike+modulation)*g*np.exp(-t*loss)
    wire=np.sin(p+.46*np.sin(p*.5+strike)+.36*edge*np.sin(2*p)*np.exp(-6.7*t))
    body=.68*np.sin(p*.5+.22)*np.exp(-t*3.)+.47*wire
    return unit(band((.72*crystal+body)*env,110,13000))


@lru_cache(128)
def torque(note,beats,drive=1.,jump=0):
    """A rubbery monophonic bass with a pitch-locked sub and a plucked
    octave. Saturate the growl path independently from the foundation.
    Only a brief curved tail is allowed to glide between pitches.
    """
    stay=beats*B
    t=clock(stay+.054)
    n=hz(note)
    pitch=1.+.057*np.exp(-130*t)+(2**(jump/12)-1)*ramp(t,.47*stay,stay)
    p=phase(n*pitch)
    start=np.exp(-t*21.)
    growl=np.sin(p*2+.72+.82*drive*np.sin(p*2)*np.exp(-t*7.))
    face=.86*np.sin(p)+.34*np.sin(2*p+.18)+.23*growl+.09*np.sin(5*p+.4)
    tuned=band(np.tanh(face*(2.1+drive)),62,3100)
    upper=band(np.tanh(growl*3.6)+.46*np.sin(p*7+.48*np.sin(p*8)),175,6400)
    y=.674*np.sin(p)+tuned*.45+upper*drive*(.071+.275*start)
    y+=.192*np.sin(p*3+.37)*(.76+.24*np.exp(-t*8.))
    env=window(t,0,.0028,stay-.002,stay+.053)
    return unit(band(y*env*(.8+.2*start),23,6700))


@lru_cache(128)
def prism_chord(key,beats,open_=False):
    """A stack of band-limited oscillators through two moving filters.
    Slow stereo motion comes from panning whole players separately.
    """
    stay=beats*B
    t=clock(stay+.318)
    base=hz(key)
    cloud=np.zeros_like(t)
    for j,cents in enumerate([-13,-4.1,.15,5,11]):
        f=base*2**(cents/1200)*(1.+.0024*np.sin((4.87+j*.21)*tau*t+.74*j))
        travel=np.cumsum(f,dtype=np.float64)/R+.203*j
        cloud+=limit_saw(travel)+.32*limit_saw(travel*.5+.46)
    body=band(cloud,91,1360)
    edge=band(cloud,1190,7500)
    drive=.34+.48*np.exp(-12*t) if not open_ else .28+.58*ramp(t,0,stay*.65)
    spun=body+edge*drive+.9*np.sin(t*tau*base+.18*np.sin(t*tau*base))
    envelope=window(t,0,.093 if open_ else .012,stay-.03,stay+.313)
    return unit(band(np.tanh(.71*spun)*envelope,82,14720))


@lru_cache(112)
def ribbon(note,beats,accent=False):
    """A bright almost vocal solo made from a phase-modulated centre,
    a curved scoop into the attack and a band of suspended upper partials.
    """
    stay=beats*B
    t=clock(stay+.241)
    f=hz(note)
    breath=.0053*np.sin(5.64*t*tau)*ramp(t,.073,.14)
    p=phase(f*(1.-.081*np.exp(-t*80.)+breath))
    front=np.exp(-t*12.4)
    x=np.sin(p+.84*np.sin(2*p)*(.35+.79*front))
    x+=.69*np.sin(.5*p+.125)+.22*np.sin(2*p+.29)
    for j,cents in enumerate([-8.,-.7,6.5]):
        r=2.**(cents/1200)
        for n in range(1,min(13,int(15600/f))):
            s=np.exp(-((n*f-(1190.+1620*front))/1100)**2)
            x+=(.31/n**.93+.076*s)*np.sin(r*t*f*tau*n+j*.6+.13*n)
    x=np.tanh(x*.57)
    shape=window(t,0,.0075,stay,stay+.236)*(.48+.52*front)
    return unit(band(x*shape,144,8630 if accent else 5720))


def air_ride(rack,sec,up=True):
    """A wide rotating metallic lift, closing neatly at the drop."""
    t=clock(sec)
    u=t/sec if up else 1.-t/sec
    bowing=np.exp(-3.*(1-u))
    y=.47*band(rack.air(t),720,15300)
    y+=.036*rack.air(t,91,1450)
    for f in [153.,462.,1380.,2756.,4570.]:
        p=phase(f*np.exp2(.78*u))
        y+=np.sin(p+.23*sin(.711*f))*.061*u
    y*=bowing*window(t,0,.011,sec-.019,sec-.001)
    return traverse(unit(y),-.69 if up else .77,.81 if up else -.79)


def fabric(rack,note,duration):
    """A quiet granular bed of inharmonic metal with a short, hard strike."""
    t=clock(duration)
    f=hz(note)
    ink=np.zeros_like(t)
    for j in range(13):
        rate=f*(j+1.792)**1.22
        if rate>16800:break
        p=phase(rate*(1.+.0037*np.cos(1.5*tau*t+.81*j)))
        ink+=np.sin(p+rack.rng.uniform(0,tau))*np.exp(-(2.+j*.71)*t/duration)/(1.+j)**.52
    return unit(band(ink*window(t,0,.005,duration*.73,duration),178,12300))
