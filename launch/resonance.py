"""New physical and electronic voices for the launch score, 48 kHz.

The oscillators, tuned resonators, exciters and stereo room are synthesized
here. There are no instrument files, imported performances or references
to commercial recordings. Seconds in this module are continuous. The
arranger and picture editor own all beat and frame decisions.
"""
from math import pi, sqrt, tau
from functools import lru_cache
import numpy as np
from scipy import signal
from continuity import RATE as R, BEAT

F=np.float32
TAU=F(tau)


def clock(seconds):
    return np.arange(max(1,round(seconds*R)),dtype=F)/R


def hz(key):
    return 440*2**((key-69)/12)


def phase(frequency):
    # An accumulated frequency contour should not flatten out near the end
    # of a swell. Use a double-precision accumulator, then wrap to radians.
    return np.remainder(np.cumsum(frequency,dtype=np.float64)*(tau/R),tau).astype(F)


def ramp(t,lo,hi):
    u=np.clip((t-lo)/(hi-lo),0.,1.)
    return u*u*(3.-2.*u)


def unit(x,power=1.):
    return np.float32(x*(power/max(1e-5,float(np.max(np.abs(x))))))


@lru_cache(256)
def filter_for(low,high,order):
    mode="bandpass" if high and low else ("highpass" if low else "lowpass")
    f=[low,high] if high and low else low or high
    return signal.butter(order,f,mode,fs=R,output="sos")


def band(x,low=0.,high=0.,order=2):
    return signal.sosfilt(filter_for(low,high,order),x,axis=0).astype(F)


def resonator(x,f,q):
    b,a=signal.iirpeak(f,q,fs=R)
    return signal.lfilter(b,a,x).astype(F)


def limit_saw(cycles):
    """PolyBLEP correction at the travelling edge of a sawtooth.

    Stereo strings are built from slightly independent bows. Smoothing
    each discontinuity before filtering avoids folding a sampled edge back
    into the evolving section as a metallic whistle.
    """
    d=np.diff(cycles,prepend=cycles[0]).astype(F)
    d=np.maximum(d,.00001)
    p=(cycles-np.floor(cycles)).astype(F)
    return 2*p-1+np.maximum(0.,1-p/d)**2-np.maximum(0.,1-(1-p)/d)**2


class Rack:
    def __init__(self,seed=13681):
        self.rng=np.random.default_rng(seed)

    def air(self,t,lo=0,hi=0):
        x=self.rng.standard_normal(len(t),dtype=F)
        if lo or hi:x=band(x,lo,hi)
        return x/max(.0001,x.std())

    def mallet(self,key,length=.71,shape=0):
        """Flexural modes on a narrow, lightly clamped strip of glass.
        The coupled tine underneath is magnetic and stays in tune while
        the body rings at inharmonic ratios. A soft second hit is detuned.
        """
        f=hz(key)
        t=clock(length*1.25)
        hard=[.53,.92,.31,.76][shape]
        a=.75*np.exp(-t*(4.1/length))
        y=.31*np.sin(f*t*TAU*.5)*a
        modes=[(1.,1.,3.4),(2.006,.22,4.6),(2.71,.21,10.7),(4.18,.079,13.4),(6.49,.084,18.6),(8.87,.059,31.)]
        for i,(k,g,v) in enumerate(modes):
            if f*k>17000:continue
            p=t*TAU*(f*k)
            bend=.32*hard*np.sin(2*p+.16)*np.exp(-t*47.)
            y+=g*np.sin(p+bend+.26*i)*np.exp(-t*v/length)*(1 if i<2 else hard)
        y+=.13*np.sin(t*TAU*f*1.004)*np.exp(-t*3./length)
        y+=.068*self.air(t,2000,12000)*np.exp(-t*243.)*hard
        return unit(y*ramp(t,0,.0028)*ramp(t,length*1.25,length*.86))

    def reed(self,key,dur=.21,edge=.6,slope=0):
        """A plucked, slightly nasal FM pulse with a short pitch scoop."""
        f=hz(key)
        t=clock(dur+.37)
        env=np.exp(-t*(2.8+edge*3.2))*ramp(t,dur+.37,dur)
        vib=.0045*np.sin(5.7*t*TAU)*ramp(t,.048,.19)
        p=phase(f*(1+.031*np.exp(-t*100)+vib+slope*np.exp(-t*46)))
        m1=np.sin(1.999*f*TAU*t+.075*np.sin(8.1*t*TAU))
        m2=np.sin(3*f*TAU*t+.37)
        ix=.21+.33*edge+1.51*edge*np.exp(-t*17.)
        y=.71*np.sin(p+ix*m1+.33*m2*env)
        y+=.32*np.sin(.5*p*2+1.4*ix*m2+.15*np.cos(2*p))
        y+=.23*np.sin(t*TAU*f*1.005+.37*m1)
        y+=.24*np.sin(.5*t*TAU*f)
        return unit(band(np.tanh(y)*env*ramp(t,0,.0028),58,7200))

    @lru_cache(192)
    def sub(self,key,beats,bite=0,glide=0):
        """Mono weight plus an asymmetric parallel for phone speakers."""
        dur=beats*BEAT
        t=clock(dur+.094)
        f=hz(key)
        p=phase(f*(1+.19*np.exp(-t*73))*(1+(2**(glide/12)-1)*ramp(t,dur*.54,dur)))
        mod=np.sin(p)
        e=.84+.16*np.exp(-t*17)
        edge=(.31+.27*bite)*np.exp(-t*8.6)
        sat=np.tanh((2.35+bite)*(.97*mod+.245*np.sin(p*2+.78)+edge*np.sin(p*4+.12)))
        x=.61*np.sin(p+.011)+.29*sat+.12*np.sin(p*3.)+.19*edge*np.sin(6.*p)
        e*=ramp(t,0,.0035)*ramp(t,dur+.091,dur-.009)
        return unit(band(x*e,23,2200))

    @lru_cache(150)
    def arco(self,key,length,open_=1):
        """A bowed ensemble with individual vibrato, bridge and air modes.
        The warmth and bow pressure change with the length of the gesture.
        """
        t=clock(length+.56)
        f=hz(key)
        bow=min(.15,length*.24) if open_ else min(.58,length*.6)
        gate=ramp(t,0,bow)*ramp(t,length+.56,length-.07)
        value=np.zeros_like(t)
        for i,detune in enumerate([-10,-4,2,9]):
            rate=4.42+self.rng.random()*1.3
            phase0=self.rng.random()*tau
            pitch=f*2**(detune/1200)*(1+.0034*np.sin(t*TAU*rate+phase0)*ramp(t,0,.38))
            pitch*=1-.012*np.exp(-29*t)+.0018*np.sin(t*TAU*1.37+i)
            position=np.cumsum(pitch,dtype=np.float64)/R+phase0
            value+=limit_saw(position)*(.93+.07*np.sin(t*TAU*(.93+i*.32)+phase0))
        scrape=.052*self.air(t,380,5200)*(1+2.3*np.exp(-t*31.))
        value+=scrape
        wood=.40*value
        for center,q,weight in [(472,2.1,.48),(955,1.8,.27),(1730,2.3,.25),(2960,2.1,.15)]:
            wood+=resonator(value,center,q)*weight
        narrow=band(wood,105,1300 if open_ else 715)
        high=band(wood,770,5600)
        pressure=.47+.37*ramp(t,0,length*.9)+.16*np.sin(t*TAU*.68)
        return unit(gate*(narrow+high*pressure*(.72 if open_ else .28)))

    @lru_cache(160)
    def brass(self,key,beats,snapped=False):
        """A short reed choir in parallel with folded, unison saws.
        Keep the opening of the filter tied to the length of the note.
        """
        f=hz(key)
        dur=beats*BEAT
        t=clock(dur+.41)
        phase1=phase(f*(1-.029*np.exp(-53*t)+.0017*np.sin(5.5*t*TAU)))
        attack=ramp(t,0,min(.017 if snapped else .061,dur*.28))
        release=ramp(t,dur+.41,dur-.02)
        mouth=np.sin(phase1+.69*np.sin(phase1))
        mist=np.zeros_like(t)
        for i,d in enumerate([-14,-7,-2,4,11,17]):
            x=t.astype(np.float64)*f*2**(d/1200)+.171*i
            x+=.011*np.sin(t*TAU*(1.4+i*.57)+d)
            mist+=limit_saw(x)
        y=np.tanh(.50*mist+.87*mouth+.22*np.sin(2*phase1+.6))
        b=band(y,115,1620)
        a=band(y,1140,8100)
        edge=.31+np.exp(-t*(3.5 if snapped else 2.8))
        return unit((b+.64*a*edge)*attack*release*(.7+.3*np.exp(-t*4.)))

    def blow(self,heavy=1):
        """Three contact times. Hard plastic tip, felt skin and shell."""
        t=clock(.52 if heavy else .31)
        fundamental=51.4 if heavy else 64.
        p=phase(fundamental+131*np.exp(-t*44.)+523*np.exp(-t*331.))
        amp=(1-.29*ramp(t,.011,.08))*np.exp(-t*(6.4 if heavy else 10.9))
        y=np.sin(p+.07*np.sin(2*p))*amp
        y+=.24*np.sin(1.95*p)*np.exp(-t*37.)
        y+=.10*self.air(t,1600,8600)*np.exp(-t*180.)
        y+=.18*np.sin(2431*t*TAU)*np.exp(-t*291.)
        return unit(np.tanh(1.56*y)*ramp(t,0,.00055)*ramp(t,t[-1],t[-1]-.103))

    def backbeat(self,detail=0):
        t=clock(.385)
        h=[213.,255.,181.,340.][detail]
        p=phase(h+143*np.exp(-t*53.))
        y=.61*np.sin(p)*np.exp(-26*t)+.24*np.sin(1.68*h*t*TAU)*np.exp(-34*t)
        strike=self.air(t,930,10750)
        for delay,width in [(0,52),(.008,103),(.021,58),(.032,19)]:
            u=np.maximum(0.,t-delay)
            y+=.225*strike*ramp(t,delay,delay+.00042)*np.exp(-width*u)
        y+=.17*self.air(t,2100,15100)*np.exp(-t*16.)
        return unit(band(np.tanh(y*1.21),113)*ramp(t,0,.0004)*ramp(t,.38,.29))

    def metal(self,dur=.062,light=0):
        t=clock(dur)
        x=self.air(t,5600,15900)
        k=self.rng.uniform(.95,1.038)
        y=np.zeros_like(t)
        for f in (5331,6920,7981,10113,13412,15251):
            y+=.17*np.sin(t*TAU*f*k+.52*np.sin(3177*t*TAU))
        e=np.exp(-t*4.9/dur)
        return unit((y+x*(.81-light*.33))*e*ramp(t,0,.0006)*ramp(t,dur,.8*dur))

    def tap(self,kind=0,pitch=1.):
        """An electromechanical key with spring, cap and release sound.
        Tiny pitch and position differences avoid machine gun repeats.
        """
        t=clock(.112)
        f=[632,1041,365,1240,839][kind]*pitch*self.rng.uniform(.92,1.07)
        click=self.air(t,1190,11900)
        air=self.air(t,300,2200)
        y=.64*np.sin(f*TAU*t)*np.exp(-t*81.)
        y+=.34*np.sin(f*1.579*TAU*t+.41)*np.exp(-t*118.)
        y+=.16*np.sin(f*3.88*TAU*t+.66)*np.exp(-t*213.)
        y+=.59*click*np.exp(-t*376.)+.49*air*np.exp(-t*105.)
        delay=self.rng.uniform(.017,.038)
        y+=.32*ramp(t,delay,delay+.0006)*np.exp(-129*np.maximum(0.,t-delay))*click
        return unit(y*ramp(t,0,.00038)*ramp(t,.111,.087))

    def wind(self,length,up=True,bright=1):
        t=clock(length)
        u=(t/length if up else 1-t/length)
        q=ramp(u,0,.99)
        dark=self.air(t,109,770)
        mid=self.air(t,723,3125)
        high=self.air(t,3000,14800)
        y=dark*(.81-.48*q)+mid*(.14+.49*q)+high*q**3*.52*bright
        # Slow speed and pitch drift move the resonances without a hard
        # digital pitch ladder. This layer comes from no recorded sweep.
        for j,f in enumerate([239,316,632,944]):
            p=phase(f*(.62+1.15*q*q)*(1+.029*np.sin(TAU*t*2+j)))
            y+=np.sin(p)*(.13-j*.02)
        return unit(y*(u**1.73)*ramp(t,0,.008)*ramp(t,length,length-.011))

    def gravity(self,key,duration=2.4):
        t=clock(duration)
        f=hz(key)
        p=phase(f*(1+1.44*np.exp(-42*t)+.12*np.exp(-3.1*t)-.46*ramp(t,.13,duration)))
        sub=np.sin(p)+.241*np.sin(2*p)+.139*np.sin(3*p)
        y=.18*self.air(t,55,360)+.08*self.air(t,235,3160)*np.exp(-t*6.)+sub
        return unit(band(y,24)*ramp(t,0,.006)*np.exp(-t*4.5/duration)*ramp(t,duration,.77*duration))

    def room(self,sec=2.34):
        """Stereo stage, early reflections first, air loss in a late tail."""
        t=clock(sec)
        out=np.zeros((len(t),2),dtype=F)
        for i in range(2):
            s=self.air(t,190,6700)*np.exp(-t*11./sec)
            s+=self.air(t,100,2600)*np.exp(-t*7.4/sec)
            s+=self.air(t,374,1180)*np.exp(-t*6.1/sec)*.53
            s*=ramp(t,.026,.087)*ramp(t,sec,.91*sec)
            s/=np.sqrt((s*s).sum())
            for delay in [.011,.026,.034,.048,.076,.113]:
                j=round(R*(delay+self.rng.uniform(-.004,.004)))
                s[j]+=self.rng.uniform(-.28,.28)
            out[:,i]=s
        return out

def flare(key,beats,width):
    """Three coupled reeds with a bright travelling formant. The envelope
    opens high, falls through the upper partials and then releases at pitch.
    Unlike the backing choir, this phrase is meant to cut through motion.
    """
    dur=BEAT*beats
    t=clock(dur+.216)
    f=hz(key)
    p=phase(f*(1+.032*np.exp(-34*t)+.0034*np.sin(TAU*t*5.31)))
    ring=np.zeros_like(t)
    for i,det in enumerate([-.0051,.0,.0073]):
        p0=t*TAU*f*(1+det*width)
        pinch=.23*np.sin(p0*2+.33)*np.exp(-t*35.)+.164*np.sin(p0)
        v=p0+pinch
        # Finite partial sum, no discontinuity. The transient has a nasal
        # formant that sinks by an octave over its first 140 milliseconds.
        sweep=1820+2430*np.exp(-16*t)
        for j in range(1,min(13,int(18400/f))):
            spec=np.exp(-((j*f-sweep)/1170)**2)
            col=.61/j**.92+spec*.164*(.51+.49*np.exp(-t*7))
            ring+=np.sin(j*v+.29*i+.07*j)*col
    amp=ramp(t,0,.008)*ramp(t,dur+.21,dur-.012)
    amp*=.52+.48*np.exp(-7*t)
    y=band(np.tanh(ring*.53)+.17*np.sin(p+.47*np.cos(p)),170,9220)
    return unit(y*amp)


def rotor(rack,key,duration):
    """An evolving spectral lift. Adjacent bands trade octaves as the
    camera backs away. Neither the fundamental nor the image is sampled.
    """
    t=clock(duration)
    body=np.zeros((len(t),2),dtype=F)
    u=t/duration
    rise=.91*u+.09*u*u
    for band_id in range(7):
        f=hz(key)*2**(band_id+2.88*rise)
        p=phase(f)
        env=np.exp(-((np.log2(f)-9.38)/1.98)**2)*ramp(f,13890.,10600.)
        y=np.sin(p+.54*np.sin(2*p)*u)*env
        spread=.75*np.sin(t*TAU*(.17+.06*band_id)+band_id*.81)
        body[:,0]+=y*np.sqrt(1+spread)
        body[:,1]+=y*np.sqrt(1-spread)
    body=band(body,117,9500)
    pulse=.797+.203*np.cos(t*TAU*2/BEAT)
    env=ramp(u,0,.72)*ramp(u,1,.972)*u**.86
    return unit(body*(pulse*env)[:,None])


def stone(rack,note,octave=0):
    """Short ceramic drum. The pitch drops inside a wedge of filtered
    noise and a second much shorter mode suggests a struck metal rim.
    """
    t=clock(.45)
    f=hz(note+octave*12)
    a=phase(f*(1+.94*np.exp(-t*42.)))
    x=np.sin(a+.66*np.sin(a*3)*np.exp(-t*33.))*np.exp(-t*12.)
    x+=.62*np.sin(1.795*f*TAU*t)*np.exp(-t*22.)
    x+=.36*rack.air(t,1600,6100)*np.exp(-t*105)
    return unit(x*ramp(t,0,.0011)*ramp(t,.45,.28))


def furnace(rack,key):
    """A pair of air displacements reaches a deep drum cavity and a long
    low plate at different times. The early slap gives the cue a physical
    scale even when the subwoofer band is absent.
    """
    t=clock(2.69)
    f=hz(key)
    x=np.zeros_like(t)
    for j,(ratio,delay) in enumerate([(1.,0),(1.501,.027),(2.004,.051),(3.98,.012)]):
        u=np.maximum(0.,t-delay)
        p=phase(ratio*f*(1+.76*np.exp(-56*u)))
        x+=np.sin(p)*np.exp(-u*(3+j))*ramp(t,delay,delay+.004)/(1+j*.25)
    ring=rack.air(t,48,870)*.27
    ring+=rack.air(t,1080,12500)*.138*np.exp(-t*9.)
    x+=ring*ramp(t,0,.002)*np.exp(-t*2.)
    return unit(band(np.tanh(1.76*x),28)*ramp(t,2.69,1.85))
