"""Original quiet score and interface Foley. No samples from the launch film.

Render a chapter at a time with audio-clock oscillators. The spoken line has
priority: a short look-ahead ducks the already low bed, the center stays free,
and the brightest frequencies are reserved for intelligible consonants.
"""
from functools import lru_cache
from math import cos, sin, pi, sqrt
import numpy as np
import pyloudnorm as pyln
from scipy import signal, ndimage

from ink import timings
from timeline import RATE as SR, voice

METER=pyln.Meter(SR)
TAU=2.*pi


def envelope(x,hz=125):
    period=SR//hz
    arr=np.pad(x,(0,-len(x)%period))
    amp=np.sqrt((arr.reshape(-1,period)**2).mean(1)+1.e-11)
    return amp,period


def track_rms(x,amount):
    a,p=envelope(x)
    level=ndimage.gaussian_filter1d(20*np.log10(a),5.,mode="nearest")
    db=-np.clip(level+22.,0.,20.)*amount
    db=ndimage.gaussian_filter1d(db,3.)
    return np.interp(np.arange(len(x)),p*(np.arange(len(db))+.5),10.**(db/20.)).astype("float32")


def vocal(samples):
    # No time-stretch or pitch conversion. The specified voice has a light,
    # high register. Control sharp fricatives independently of its vowels.
    a=np.array(samples,dtype=np.float32)
    x=signal.sosfilt(signal.butter(2,76.,btype="high",fs=SR,output="sos"),a).astype("float32")
    x*=10**((-21.-METER.integrated_loudness(x))/20.)
    hi=signal.sosfiltfilt(signal.butter(2,6500.,btype="high",fs=SR,output="sos"),x).astype("float32")
    x-=hi*(.12+.68*(1.-track_rms(hi*2.3,.82)))
    x*=track_rms(x,.32)
    # Stereo dual mono adds 3 LU. Keep enough peak headroom for the AAC
    # encoder and allow the short note at the start of each chapter.
    x*=10**((-19.35-METER.integrated_loudness(x))/20.)
    x=.832*np.tanh(x/.832)
    ramp=np.linspace(0,1,min(480,len(x)//4),dtype=np.float32)**2
    x[:len(ramp)]*=ramp
    x[-len(ramp):]*=ramp[::-1]
    return x


def put(y,start,x,amp=1.,pan=0.):
    i=round(start*SR)
    if i<0:
        x=x[-i:]
        i=0
    if i>=len(y) or not len(x):
        return
    n=min(len(y)-i,len(x))
    y[i:i+n,0]+=x[:n]*(amp*sqrt((1.-pan)*.5))
    y[i:i+n,1]+=x[:n]*(amp*sqrt((1.+pan)*.5))


@lru_cache(96)
def crystal(note,kind):
    """Soft mallets, a bowed glass tail and a damped resonant low voice."""
    f=440.*2**((note-69.)/12.)
    length={"bell":1.67,"bow":4.1,"pulse":1.9,"drop":.355}[kind]
    t=np.arange(round(length*SR),dtype=np.float32)/SR
    freq=TAU*f*t
    if kind=="bell":
        stroke=np.sin(freq+.42*np.sin(2.004*freq)*np.exp(-13*t))+.22*np.sin(2.002*freq+.25)+.063*np.sin(3.941*freq)
        return stroke*(1-np.exp(-347*t))*np.exp(-3.9*t)
    if kind=="bow":
        return (.45*np.sin(.998*freq)+.45*np.sin(1.0016*freq)+.19*np.sin(2*freq))*(np.sin(pi*t/length)**2)
    if kind=="drop":
        return (np.sin(freq+.65*np.exp(-37*t))+.31*np.sin(2.14*freq))*(1-np.exp(-830*t))*np.exp(-24*t)
    return np.tanh(1.1*np.sin(freq)+.22*np.sin(2.*freq))*(1-np.exp(-21*t))*np.exp(-2.85*t)


def bed(y,start_sec):
    """An original five-voice progression, time-based across chapter cuts."""
    beat=60/106.
    harmony=[(38,57,64,66,73),(35,54,61,66,69),(31,55,62,69,71),(33,55,59,64,71),
             (40,55,62,66,71),(35,57,61,66,74),(31,57,62,66,71),(33,57,61,64,71)]
    bar=beat*4
    for n in range(int(start_sec//bar)-2,int((start_sec+len(y)/SR)//bar)+2):
        d=n*bar-start_sec
        chord=harmony[n%len(harmony)]
        opening=n<5
        strength=.83 if opening else .53
        for i,note in enumerate(chord[1:]):
            put(y,d+i*.041-.72,crystal(note,"bow"),.00465*strength,[-.76,.68,-.48,.37][i])
        put(y,d,crystal(chord[0],"pulse"),.011*strength)
        if n % 4 in (0,3) or opening:
            order=[(0.,2),(1.5,4),(2.75,3)] if n%2==0 else [(.5,1),(1.75,3),(3.,4)]
            for j,(b,i) in enumerate(order):
                put(y,d+b*beat,crystal(chord[i]+(12 if opening and j==2 else 0),"bell"),
                    strength*(.014 if opening else .009),-.56+.49*j)


def foley(y,cue,origin,draw):
    start=cue.start-origin
    dur=cue.duration
    if abs(cue.start-cue.section_start)<.001:
        put(y,start+.045,crystal(74,"drop"),.044,-.31)
        put(y,start+.142,crystal(81,"bell"),.021,.44)
    # Keep the same small click when the viewer switches between languages.
    # The camera uses independent shot lengths, so cueing by absolute time
    # from the other cut would put some taps over completely different words.
    if draw is None:
        return
    rng=np.random.default_rng(cue.seed)
    for name,at,length,x,ypos,offset in timings(cue,draw):
        if not (0 < x < 1920 and 0 < ypos < 940):
            continue
        pan=float(np.clip((x-960.)/1450.,-.56,.56))
        if name=="tap":
            n=round(SR*.078)
            t=np.arange(n)/SR
            sound=(rng.normal(size=n)*.44+np.sin(TAU*669*t)+.31*np.sin(TAU*1190*t))*np.exp(-99*t)
            put(y,start+at,sound,.033,pan)
            put(y,start+at+.039,crystal(83,"drop"),.009,pan)
        elif offset<.34:
            # A faint drag follows the pressure and duration of the nib.
            # Skip stationary marks that only come into view after a pan.
            n=round(SR*length)
            t=np.arange(n)/SR
            w=signal.sosfilt(signal.butter(2,[890.,5280.],btype="bandpass",fs=SR,output="sos"),rng.normal(size=n))
            w*=np.sin(pi*t/length)**2*(.55+.25*np.sin(19*t)+.2*np.sin(36*t))
            put(y,start+at,w,.0057,pan)


def mix(cues,music=True,draw=None):
    """Hold only the current chapter and its voice envelope in memory."""
    count=sum(s.frames for s in cues)*(SR//cues[0].fps)
    out=np.zeros((count,2),np.float32)
    mono=np.zeros(count,np.float32)
    origin=cues[0].start
    if music:
        bed(out,origin)
    for cue in cues:
        pcm=vocal(voice(cue.row,cue.lang,cue.raw))
        i=round((cue.start-origin+cue.lead)*SR)
        mono[i:i+len(pcm)]=pcm
        if music:
            foley(out,cue,origin,draw)
    if music:
        amp,stride=envelope(mono)
        gate=ndimage.maximum_filter1d(np.clip(amp*26.,0.,1.),33)
        duck=ndimage.gaussian_filter1d(gate,10.)
        for a in range(0,count,SR*30):
            b=min(a+SR*30,count)
            gain=np.interp(np.arange(a,b),np.arange(len(duck))*stride,1.-.55*duck)
            out[a:b] *= gain[:,None].astype(np.float32)
    out+=mono[:,None]
    fade=np.linspace(0,1,int(SR*.044),dtype=np.float32)
    out[:len(fade)]*=fade[:,None]
    out[-len(fade):]*=fade[::-1,None]
    # A chapter's first phrase and final consonant are never faded.
    return np.clip(out,-.864,.864)
