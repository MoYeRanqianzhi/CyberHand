"""Original synthesis for the 38-bar concept cut, at 48 kHz.

There are no sample libraries or pieces of previously recorded scores.
All attacks, modal rings, key mechanisms and sweeps are generated from
oscillators and filtered noise. The transient remains separate from
the note so the director can move a click without changing harmony.
"""
import math
import numpy as np
from scipy import signal

SR = 48000
TAU = math.tau


def axis(sec):
    return np.arange(round(SR*sec), dtype=np.float64) / SR


def pitch(midi):
    return 440.*2**((midi-69)/12.)


def attack(t, length):
    return 1. - np.exp(-t/length)


def gate(t, length=.006):
    return np.minimum(1., (t[-1]-t)/length).clip(0.,1.)


def norm(wave):
    rms = np.sqrt(np.mean(np.square(wave)))
    return wave / max(.00001, rms)


def filter_audio(sound, low=0., high=0., order=2):
    """Apply a causal pass filter. A second pass for high cut permits a
    gentle slope on noisy tails without any pre-ringing before the cut."""
    for cutoff, kind in ((low,"highpass"), (high,"lowpass")):
        if cutoff:
            sos=signal.butter(order, cutoff, fs=SR, btype=kind, output="sos")
            sound=signal.sosfilt(sos, sound, axis=0)
    return sound


class Synth:
    def __init__(self, seed=23711):
        self.rng = np.random.default_rng(seed)

    def noise(self, t, low=0., high=0.):
        return norm(filter_audio(self.rng.standard_normal(len(t)),low,high))

    def kick(self, sub=46, tail=.37):
        """A pointy front drops into a long, rounded membrane. Offset
        harmonics leave the fundamental free for the bass release."""
        t=axis(tail)
        p=TAU*(sub*t+2.70*(1-np.exp(-t/.027))+.61*(1-np.exp(-t/.0023)))
        body=np.sin(p-.44)*np.exp(-t/(tail*.34))
        bite=np.sin(2.05*p+.34)*np.exp(-t/.031)
        top=self.noise(t,2600,10700)*np.exp(-t/.0045)
        return np.tanh(body*1.69+.37*bite+.19*top)*gate(t,.06)*attack(t,.00024)

    def snare(self, shift=1.):
        t=axis(.31)
        p=TAU*shift*(177*t+.44*(1.-np.exp(-t/.014)))
        skin=(.48*np.sin(p)+.29*np.sin(p*1.38+.51))*np.exp(-t/.047)
        edges=self.noise(t,1170,10300)
        wire=.22*edges*np.exp(-t/.065)
        for j in (0,.007,.018):
            wire+=edges*np.where(t>=j,.16*np.exp(-(t-j)/.011),0.)
        air=.16*self.noise(t,5900,15600)*np.exp(-t/.034)
        return np.tanh(1.37*(wire+skin+air))*attack(t,.00033)*gate(t)

    def hat(self, open_hat=False):
        """Small metal washers, deliberately inharmonic in the top end."""
        t=axis(.266 if open_hat else .09)
        color=self.rng.uniform(.95,1.055)
        consonant=sum(np.sin(TAU*t*f*color+self.rng.uniform(-2,2))
                      for f in (5231,6463,8214,10627,12266,13239))
        brass=.12*consonant+.58*self.noise(t,6500,14800)
        decay=.054 if open_hat else self.rng.uniform(.008,.019)
        return brass*attack(t,.00072)*np.exp(-t/decay)*gate(t,.012)

    def switch(self, k=1., down=True):
        """A real-world action gets two contacts and a low enclosure.
        The soft second transient is the rebound, not a sampled click."""
        t=axis(.086)
        color=k*self.rng.uniform(.935,1.065)*(1. if down else 1.46)
        tone=np.zeros_like(t)
        for f,weight,decay in ((376,.49,.011),(712,.33,.0086),(1187,.20,.0067),
                               (2376,.15,.006),(3263,.15,.0049),(6481,.074,.003)):
            tone += weight*np.sin(TAU*f*color*t)*np.exp(-t/decay)
        n=self.noise(t,2030,12700)
        ring=tone+.32*n*np.exp(-t/.0041)
        ring+=.37*np.roll(ring,round(SR*self.rng.uniform(.005,.011)))
        return np.tanh(ring*1.36)*attack(t,.00024)*gate(t)

    def chime(self, midi, sustain=.68, soft=.0):
        """A dry crystalline transient and a sparse, slightly split body.
        Non-harmonic partials fall away early to keep fast figures clean."""
        t=axis(sustain)
        f=pitch(midi)
        out=np.zeros_like(t)
        for i,(ratio, gain, width) in enumerate(((1,.81,.347),(2.003,.32,.223),
                          (3.022,.14,.146),(4.82,.085,.064),(7.31,.049,.032))):
            if f*ratio>16200:
                continue
            p=TAU*ratio*f*t+.095*i*np.sin(TAU*1.35*t)
            out+=gain*np.sin(p+.5*i)*np.exp(-t/(sustain*width))*(1.-soft*.14*i)
        out+=.16*np.sin(TAU*(f-.91)*t)*np.exp(-t/(sustain*.33))
        return out*gate(t,.031)*attack(t,.0016+.006*soft)

    def bass(self, midi, length, end=None, drive=.62):
        """Phase-locked mono low end with a tongue of closing overtones."""
        t=axis(length)
        f=pitch(midi)
        target=pitch(midi if end is None else end)
        amount=np.clip((t-length*.61)/(.30*length),0,1)
        hz=f+(target-f)*amount**2*(3-2*amount)
        p=np.cumsum(hz)*(TAU/SR)+.48*attack(t,.016)
        h=np.exp(-t/.064)
        x=(np.sin(p)+.49*np.sin(2*p+.23)+.13*np.sin(p*3+1.1))
        x+=h*(.47*np.sin(4*p)+.29*np.sin(6*p-.3)+.17*np.sin(9*p))
        pluck=np.tanh(x*(1.15+drive*1.45))
        out=.64*pluck+.36*np.sin(p)
        return filter_audio(out*gate(t,min(.062,length*.28))*attack(t,.0036)
                            *(.63+.37*h),27,1730)

    def pulse(self, midi, length=.38, bite=.8):
        """A bright, tuned rhythmic voice, with a brief FM opening and
        detuned harmonic decay. All partials stay well below Nyquist."""
        t=axis(length)
        f=pitch(midi)
        p=TAU*t*f
        shape=np.exp(-t/.061)
        mod=bite*(.96*shape+.16)*np.sin(p*2.0)
        a=np.sin(p+mod)+.4*np.sin(2.001*p+.34+mod*.6)
        b=sum(np.sin(p*n*.9986+.1*n)/n**.95 for n in range(1,9) if f*n<16000)
        tone=np.tanh((.86*a+.69*b)*(.8+.24*shape))
        return tone*attack(t,.0019)*np.exp(-t/(length*.345))*gate(t,.035)

    def strings(self, midi, seconds, brightness=.6, swelling=.24, release=.29):
        """Paired detuned oscillator banks on opposite sides of the stage.
        Slightly different phase, breath and pitch curves make the sides
        wide without reversing any signal in a mono downmix."""
        t=axis(seconds)
        f=pitch(midi)
        out=np.zeros((len(t),2),dtype=np.float64)
        start=self.rng.uniform(.73,1.25)
        for side in (0,1):
            for i,cents in enumerate((-6.9, .5, 6.15)):
                detune=(cents+(-1 if side else 1)*1.35)*.00057762
                phi=self.rng.uniform(-math.pi,math.pi)
                a=TAU*t*f*(1.+detune)+phi+.075*np.sin(TAU*4.37*t+phi)
                q=.82+.18*np.sin(TAU*.89*t+phi)
                harmonic=np.zeros_like(t)
                for j in range(1,7):
                    harmonic+=np.sin(j*a+phi*j*.13)*(.53+brightness*.36)**(j-1)/j**.84
                out[:,side]+=.41*q*harmonic
        env=attack(t,swelling*start)*gate(t,release)
        return out*env[:,None]

    def surge(self, seconds, rise=True, note=49, thin=False):
        """A granular air sweep made by sweeping through octave bands.
        Quiet pitched edges orient the ear before a large camera move."""
        t=axis(seconds)
        x=t/seconds if rise else 1.-t/seconds
        output=np.zeros_like(t)
        for i, center in enumerate([170,369,816,1870,3320,6200,10330]):
            energy=np.exp(-((x-(i+.75)/7)/.30)**2)
            band=self.noise(t,center*.63,center*1.52)
            output+=band*energy*(.60**(i*.29))*(1 if i>=2 or not thin else .10)
        fundamental=pitch(note)
        phase=TAU*np.cumsum(fundamental*2**(1.38*x))/SR
        output=.46*output+(.012 if thin else .072)*(np.sin(phase)+np.sin(2.013*phase))
        return output*attack(t,.025)*gate(t,.055)*(.04+.96*x**2.4)

    def drop(self, seconds=1.73, f=46):
        t=axis(seconds)
        p=TAU*(f*t+3.39*attack(t,.13)+.32*attack(t,.005))
        sub=np.sin(p)*np.exp(-t/(seconds*.28))
        punch=.18*self.noise(t,52,253)*np.exp(-t/.21)
        snap=.12*self.noise(t,1230,8720)*np.exp(-t/.092)
        return np.tanh(1.3*sub+punch+snap)*gate(t,.126)*attack(t,.001)
