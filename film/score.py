"""An original, through-composed 128 BPM instrumental and sound design.

Use one tempo map for music, foley, and the program monitor. Gain
automation makes room for speech *on screen*: every time the viewer
needs to read an exception, the mix loses density as well as volume.
"""
import math
import time

import numpy as np
import pyloudnorm as pyln
import soundfile as sf
from scipy import signal, ndimage

from development import CHECKS, REPLAY, FIX
from instruments import Synth, SR, axis, filter_audio
from reels import BEAT, BAR, EDIT, AUDIT, DEVELOP, RELEASE, WALL, END, CACHE

# Five-note voicings are deliberately open. Low voices have their own
# syncopated entrances and the top voices lead into the next bar.
CHORDS = {
    "f": (30, (49, 56, 57, 64, 68)),  # F sharp minor ninth
    "d": (26, (50, 57, 61, 64, 68)),
    "b": (35, (50, 54, 57, 61, 66)),
    "a": (33, (49, 52, 59, 64, 68)),
    "e": (28, (47, 54, 59, 62, 66)),
    "c": (37, (49, 56, 59, 63, 68)),
    "u": (28, (52, 57, 59, 64, 66)),
    "x": (30, (49, 54, 59, 63, 68)),
}
MAP = ("f d b c   f d a c   d a b c   f b e c   f d u a c   "
       "f b d e c   a u   b d f e d u a f x x").split()
assert len(MAP)*BAR == END


def fade(clock, start, stop):
    a=np.clip((clock-start)/(stop-start),0.,1.)
    return a*a*(3.-2.*a)


class Mix:
    """Independent buses keep the sub in the centre. The short, dark
    stereo chamber is fed only by tuned voices, contacts and textures."""
    def __init__(self):
        self.s=Synth()
        self.n=round(SR*END)
        self.sec=np.arange(self.n,dtype=np.float64)/SR
        self.group = {k:np.zeros((self.n,2),dtype=np.float32) for k in
                      ("impact","low","air","lead","kit","fx","space","returns")}
        self.duck=np.ones(self.n,dtype=np.float32)
        self.rng=np.random.default_rng(124)

    def put(self, bus, start, sound, level, pan=0., wet=0.):
        # All cues are placed on the master sample clock. Negative pickup
        # notes and release tails beyond the cut are explicitly trimmed.
        offset=round(start*SR)
        a,b=max(0,offset),min(self.n,offset+len(sound))
        if a>=b:
            return
        amp=np.array((math.sqrt(1.-pan),math.sqrt(1.+pan)),dtype=np.float32)*level
        part=sound[a-offset:b-offset]
        if part.ndim==1:
            part=part[:,None]
        strip=np.float32(part)*amp
        self.group[bus][a:b]+=strip
        if wet:
            self.group["space"][a:b]+=wet*strip

    def echo(self,t,wave,volume,pan,wet=.16,beats=.75):
        for k,weight in enumerate((1.,.205,.102,.052)):
            self.put("lead",t+BEAT*beats*k,wave,volume*weight,
                     pan if k==0 else (-1)**k*(.34+abs(pan)/3),wet)

    def click(self,t,pan=.0,k=1.,level=.14):
        self.put("fx",t,self.s.switch(k),level,pan,.18)
        self.put("fx",t+.071,self.s.switch(k,False),level*.45,pan,.14)

    def shush(self,start,stop,volume=.14,note=49,thin=False,reverse=False):
        for side in (-1,1):
            self.put("fx",start,self.s.surge(stop-start,not reverse,note,thin),
                     .68*volume,.84*side,.12)

    def beat(self,t,volume=1.,compact=False):
        self.put("impact",t,self.s.kick(49. if compact else 45.5,
                                       .28 if compact else .40),.69*volume)
        lo=max(0,round((t-.004)*SR))
        hi=min(self.n,round((t+.31)*SR))
        x=self.sec[lo:hi]-t
        gain=1.-.68*volume*fade(x,-.004,.0)*np.exp(-np.maximum(x,0)/.116)
        self.duck[lo:hi]=np.minimum(self.duck[lo:hi],gain)

    def chords(self):
        """The two wide swells relate the creative and engineering scenes.
        The closing octave opens across the field as each new row appears.
        """
        gains=[.069,.079,.08,.099, .115,.105,.102,.114,
               .12,.10,.113,.104, .046,.046,0.,.042,.065,.086,.10,.081,.089,
               .136,.115,.098,.091,.115, .067,.081,
               .076,.097,.113,.133,.151,.155,.163,.159,.116,.045]
        for bar, name in enumerate(MAP):
            root, chord=CHORDS[name]
            at=bar*BAR
            amount=gains[bar]
            if not amount:
                continue
            # Several low layers share the attack, but there is no
            # periodic ensemble loop. Each voice gets new tuning drift.
            for n, tone in enumerate(chord):
                if bar in (0,1,12,13,15,26) and n in (1,2):
                    continue
                voice=self.s.strings(tone,BAR+.37,.36+.44*bar/38,
                                     .057 if bar in (4,8,21,32,34) else .28,.39)
                self.put("air",at+.012*n,voice,amount*(.76-.087*n),
                         (-1)**n*(.10+.035*n),.33)
            if 28<=bar<=35:
                # A slow upper line rises through the pullback. Leave
                # space over the final two bars for the identity chime.
                upper=(68,69,73,74,76,78,80,80)[bar-28]
                self.put("air",at,self.s.strings(upper,BAR+.63,.43,.43,.51),
                         .043+.006*(bar-28),-.27,.49)
            if bar in (0,2,8,9,12,15,19,20,26,27,28,29,34,35,36):
                self.put("low",at+.03,self.s.bass(root,1.53,drive=.24),.15 if bar<28 else .24)

    def rhythm(self):
        # Swing applies to the off subdivisions and the offbeats move a
        # few ms around the rigid machine-clock cues in the checking shot.
        for bar in range(37):
            root, notes=CHORDS[MAP[bar]]
            base=bar*BAR
            if bar in (0,1,8,12,14,15,26,27,36):
                continue
            bold=bar in (4,5,6,7,10,11,17,18,21,22,23,24,25,30,31,32,33,34,35)
            drive=1. if bold else .64
            if bar in (2,3,9,13,16,19,20,28,29):
                kicks=(0,10) if bar%2==0 else (0,7,12)
            elif bar>=30:
                kicks=(0,4,8,12) if bar not in (31,33,35) else (0,4,7,10,12)
            else:
                kicks=((0,6,8,13),(0,5,10,12),(0,4,8,11,14),(0,6,10))[bar%4]
            for k in kicks:
                self.beat(base+k*BEAT/4,(1. if k==0 else .83)*drive,k%4!=0)
            if bar not in (2,3,13,16,19,20,28):
                for k in ([8] if bar in (21,24,29,35) else [4,12]):
                    t=base+BEAT*k/4
                    self.put("kit",t+.007,self.s.snare(self.rng.uniform(.955,1.04)),.32*drive,.04,.23)
                    self.put("kit",t-.006,self.s.switch(.83),.125*drive,-.23,.09)
            if bar!=13:
                for k in range(2 if not bold else 1,16):
                    if k%2 and (self.rng.random()>.33 or not bold):
                        continue
                    accent=k%4==2
                    op=accent and bar in (5,7,11,22,23,30,31,32,33)
                    t=base+BEAT*k/4+(.013 if k%2 else 0)+self.rng.uniform(-.003,.003)
                    self.put("kit",t,self.s.hat(op),(.073 if accent else .034)*drive,
                             self.rng.uniform(-.50,.50),.054)
            if not bold:
                continue
            # Short gaps in the plucked bass matter as much as its notes.
            notes_low=((0,3,0), (3.55,2,12), (6.1,1.65,0), (8,3,0),
                       (11.5,1.64,7),(14.,1.86,12)) if bar%2==0 else (
                       (0,4,0),(5,1.5,7),(7.,2.7,12),(10.3,1.5,0),(12.15,3.35,0))
            for k,length,octave in notes_low:
                m=root+octave
                if m<29:
                    m+=12
                target=CHORDS[MAP[bar+1]][0] if k>=12 and bar%4==3 else None
                self.put("low",base+BEAT*k/4,self.s.bass(m,length*BEAT/4,target),
                         .331 if octave==0 else .213)
            # A little high-passed servo rhythm under the glass attacks.
            for k in ([3,7,10,15] if bar%2==0 else [2,5,11]):
                t=base+BEAT*k/4+.008
                self.put("kit",t,self.s.switch(.86 if k%3 else 1.53),.089,
                         (-1)**(k//2)*.36,.05)

    def voices(self):
        # The signature is a short, displaced answer to the launch
        # question. It reappears above a different bass in the close.
        calls=[(.0,66,.8),(.75,73,.51),(1.5,71,.58),(3.25,64,.9),
               (4.,68,.74),(5.5,69,.47),(6.75,61,.62)]
        for start,delta,amount in ((0,0,.086),(4,0,.158),(10,-5,.11),
                                   (21,0,.166),(30,0,.152),(34,0,.15)):
            for beat,n,w in calls:
                pos=start*BAR+beat*BEAT
                # Revoice the same rhythmic answer against the current
                # chord, avoiding a fixed transposition against the bass.
                tones=CHORDS[MAP[int(pos/BAR)]][1]
                target=n+delta
                note=min([m+i for m in tones for i in (0,12,24)],
                         key=lambda m:abs(m-target))
                self.echo(pos,self.s.pulse(note,.69,.62),w*amount,.22*math.sin(pos*3),.35)
                self.put("lead",pos,self.s.chime(note+12,.87,.69),amount*w*.43,-.21,.23)
        # Sparkling, short, asymmetrical arpeggios. A regular slow
        # alternation would sound too close to an alert loop on its own.
        for bar in [2,3,4,5,6,7,9,10,11,16,17,18,22,23,24,25,27,28,29,30,31,32,33]:
            chord=CHORDS[MAP[bar]][1]
            speed=bar>=29
            steps=range(16) if speed else (0,2,3,6,8,10,13,15)
            for k in steps:
                if (k+bar*2)%11 in (1,7):
                    continue
                degree=(0,3,2,4,1,2,3,2,4,0,2,3,2,4,1,3)[(k+bar*3)%16]
                note=chord[degree]+(12 if k%3==1 or degree<2 else 0)
                v=(.087 if speed else .066)*(.72+.32*math.cos(k*.89))
                t=BAR*bar+k*BEAT/4+(.011 if k%2 else 0.)
                self.put("lead",t,self.s.pulse(note,.266,.43),v,
                         .52*math.cos(bar*1.32+k*1.46),.29)
        # The picture opens out once over the water, and once at scale.
        for at, root, level in [(EDIT,54,.117),(EDIT+BEAT*1.5,61,.077),
                               (35.625,57,.088),(DEVELOP,54,.102),(WALL,59,.069),
                               (WALL+BAR*5,52,.105),(WALL+BAR*6,57,.145)]:
            for n,step in enumerate([0,7,14,16]):
                self.echo(at+n*.031,self.s.chime(root+step,2.2,.58),
                          level*(1.-.15*n),(n-1.5)*.25,.45)
        # Three short contact tones resolve in the settled brand mark.
        for pos,note,v,pan in [(16.07,61,.138,-.30),(16.29,68,.14,.25),
                               (16.58,78,.092,.0),(16.58,54,.131,.0)]:
            self.put("lead",WALL+pos,self.s.chime(note,2.01,.22),v,pan,.56)

    def foley(self):
        for t,p,ratio in ((.32,-.65,.9),(.83,.15,1.2),(1.21,-.19,.8),
                          (6.09,.46,.84),(8.20,-.29,1.28),(9.61,-.31,1.51),
                          (11.01,-.19,1.8),(11.62,.5,1.2),
                          (18.52,-.34,1.4),(19.15,-.55,.62),(19.73,-.63,1.3),
                          (19.80,-.25,.84),(20.25,-.38,1.17),(21.91,.61,.73),
                          (AUDIT+7.4,-.37,1.32),(AUDIT+FIX,.44,.71),
                          (AUDIT+14.49,.1,.84),(DEVELOP+7.83,.25,.93)):
            self.click(t,p,ratio,.204)
        # Vary the timing and velocity within every burst of keystrokes.
        for a,b,cnt,vol in ((1.39,2.25,9,.083),(2.33,3.60,17,.080),(3.68,4.19,6,.09),
                            (22.64,23.87,20,.083),(DEVELOP+3.30,DEVELOP+4.47,17,.092),
                            (DEVELOP+5.49,DEVELOP+6.65,19,.094),
                            (DEVELOP+6.79,DEVELOP+7.37,10,.10)):
            for j in range(cnt):
                t=a+(b-a)*(j+self.rng.uniform(-.23,.23))/cnt
                self.put("fx",t,self.s.switch(self.rng.uniform(.85,1.42)),
                         vol*self.rng.uniform(.6,1.1),self.rng.uniform(-.23,.23),.095)
        # The last audition tap is a low, deadened double throw. On the
        # second pass it resolves with the rest of the measured checks.
        for i,t in enumerate(CHECKS):
            p=-.51+.34*(i%4)
            at=AUDIT+t
            if i==11:
                self.click(at,.36,.59,.22)
                self.put("fx",at,self.s.drop(.61,61.7),.27,.0,.17)
                continue
            n=(59,66,73,69,61,68,76,73,64,71,78)[i]
            self.put("fx",at,self.s.chime(n,.24),.093,p,.16)
            self.put("fx",at,self.s.switch(.76+.12*(i%4)),.105,p,.1)
        for j,t in enumerate(REPLAY):
            p=-.62+.41*(j%4)
            n=(50,57,61,64,66,69,73,76,78,81,85,88)[j]
            self.put("fx",AUDIT+t,self.s.chime(n,.245,.58),.080,p,.22)
            self.put("fx",AUDIT+t,self.s.switch(.86+.2*(j%4)),.072,p,.071)
        for n,t in enumerate((.8,1.48,2.63,3.38,6.62,7.56,8.14,10.52,12.61,15.02)):
            self.put("fx",WALL+t,self.s.chime((61,66,71,73,66,69,71,76,80,73)[n],.49,.5),
                     .069,(-1)**n*min(.88,t*.163),.34)
        for a,b,n in ((6.60,7.47,18),(12.36,14.1,29),(WALL+.81,WALL+7.3,81)):
            for _ in range(n):
                z=self.rng.random()
                t=a+(b-a)*z**.69
                self.put("fx",t,self.s.switch(.63+self.rng.random()*1.36),
                         (.08-.044*z)*self.rng.uniform(.4,1.),self.rng.uniform(-.88,.88),.30)

        for t,length,vol,note in [(1.4,.45,.13,61),(6.1,.49,.093,57),
                                  (7.5,1.21,.24,54),(9.28,.53,.146,47),
                                  (10.72,.43,.153,49),(12.71,1.23,.23,49),
                                  (15.,1.43,.32,50),(18.,1.16,.15,57),
                                  (19.43,.74,.14,49),(20.92,.64,.19,52),
                                  (22.5,.91,.26,49),(24.9,.46,.141,49),
                                  (31.45,.66,.14,54),(32.83,.68,.17,54),
                                  (33.75,1.,.198,50),(35.625,.66,.138,54),
                                  (DEVELOP,1.47,.28,49),(DEVELOP+2.57,.82,.182,57),
                                  (RELEASE,1.,.181,56),(WALL,1.05,.102,52),
                                  (WALL+3.75,2.86,.139,52),(WALL+7.5,3.77,.188,54),
                                  (WALL+11.25,3.72,.26,57),(WALL+13.27,1.6,.18,54),
                                  (WALL+16.5,1.43,.126,56)]:
            self.shush(t-length,t,vol,note,thin=vol<.185)
            if vol>.18:
                self.shush(t,t+.56*length,vol*.7,note,reverse=True)
        for at,gain,note in [(0.,.31,46),(7.50,.24,46),(15.,.34,36.7),(22.50,.35,46),
                             (33.75,.22,41.2),(DEVELOP,.32,46),(RELEASE,.30,55),
                             (WALL+7.5,.29,36.7),(WALL+11.25,.49,55),(WALL+13.125,.31,46),
                             (WALL+16.50,.132,46)]:
            self.put("impact",at,self.s.drop(1.66,note),gain)
        for t in (7.50,15.,33.75,DEVELOP,RELEASE,WALL+7.5,WALL+11.25,WALL+13.125):
            for side in (-1,1):
                ts=axis(1.9)
                breath=.101*self.s.noise(ts,4260,15740)*np.exp(-ts/.36)
                self.put("kit",t,breath,.46,side*.76,.23)

    def chamber(self):
        # A deterministic, damped stochastic room. Early arrivals are
        # lateral and distinct, late energy is diffuse. Convolution is
        # local and works on our generated send bus only.
        clock=axis(2.1)
        for ch in (0,1):
            ir=filter_audio(self.rng.standard_normal(len(clock)),260,5700)
            ir*=fade(clock,.019,.063)*np.exp(-clock/.338)
            ir*=.66/np.sqrt(np.sum(ir**2))
            for delay,level in ((.021,.27),(.034,.15),(.044,.18),(.076,.13)):
                ir[round((delay+.0027*ch)*SR)]+=level
            send=self.group["space"][:,ch]*.77+self.group["space"][:,1-ch]*.23
            self.group["returns"][:,ch]=signal.oaconvolve(send,np.float32(ir))[:self.n]

    def bus(self):
        t=self.sec
        music=np.zeros((self.n,2),dtype=np.float32)
        for name,amount,gain in [("low",1.,.86),("air",.64,1.14),("lead",.43,1.31)]:
            music+=gain*self.group[name]*(1.-amount*(1.-self.duck[:,None]))
        music+=self.group["kit"]+.82*self.group["impact"]
        # Pull the stereo field into the program monitor, keep the next
        # cut free of music, then restore the full field on the replay.
        narrow=fade(t,16.,16.91)*(1.-fade(t,17.96,18.82))
        mono=filter_audio(music.mean(axis=1),200,4550)
        music = music*(1.-.95*narrow[:,None])+.55*(narrow*mono)[:,None]
        pause=fade(t,27.76,27.91)*(1.-fade(t,29.18,30.07))
        music*=1.-.963*pause[:,None]
        music*=1.-.67*(fade(t,46.6,46.94)*(1.-fade(t,47.5,48.84)))[:,None]
        # A gentle lift over the retreat stays below the final transient.
        music*=1.+.123*(fade(t,WALL+2.,WALL+9.)*(1.-fade(t,WALL+13.5,WALL+15.)))[:,None]
        scene=self.group["fx"]+.96*self.group["returns"]
        program=filter_audio(music+scene,28,19000)
        # The transient and bass share a 46 Hz centre. Tame that shelf
        # and retain definition in the 700 Hz to 3 kHz register for
        # smaller speakers. Zero phase keeps the mechanical touches on
        # their original frames and the note's two sides time-aligned.
        def lowpass(hz, data):
            return signal.sosfiltfilt(signal.butter(2,hz,fs=SR,output="sos"),data,axis=0)
        program-=.315*lowpass(133,program)
        program+=.185*(lowpass(3230,program)-lowpass(635,program))
        # Preserve a few dB of crest factor. The linked limiter uses a
        # short pre-window, and a longer release for the large bass drops.
        program=np.tanh(program*.89)/.89
        program*=fade(t,.0,.005)[:,None]*(1.-fade(t,END-.59,END-.027)[:,None])
        meter=pyln.Meter(SR)
        for _ in range(3):
            program*=10**((-14.08-meter.integrated_loudness(program))/20)
            peak=ndimage.maximum_filter1d(np.max(np.abs(program),axis=1),size=721)
            envelope=np.minimum(1., .837/np.maximum(.0001,peak))
            smoothed=signal.lfilter([.0013],[1.,-.9987],envelope,
                                    zi=[.9987])[0]
            program*=np.minimum(smoothed,ndimage.uniform_filter1d(envelope,217))[:,None]
        true_peak=0.
        for start in range(0,self.n,SR*4):
            segment=program[max(0,start-200):start+SR*4+200]
            peak=np.max(np.abs(signal.resample_poly(segment,4,1,axis=0)))
            true_peak=max(true_peak,peak)
        program*=min(1.,.862/true_peak)
        print("Mix",round(meter.integrated_loudness(program),3),"LUFS,",
              round(20*np.log10(min(true_peak,.862)),3),"dBTP",flush=True)
        for tag,x in (("score",music),("foley",scene),("master",program)):
            if not np.isfinite(x).all():
                raise RuntimeError(tag)
            sf.write(CACHE/(tag+".wav"), x, SR, subtype="FLOAT")
        print("Monitor peak levels",[(k,round(float(np.max(abs(v))),3)) for k,v in self.group.items()])


def build():
    t=time.perf_counter()
    board=Mix()
    for work in (board.chords,board.rhythm,board.voices,board.foley,board.chamber,board.bus):
        work()
        print(work.__name__,round(time.perf_counter()-t,2),"s",flush=True)


if __name__=="__main__":
    build()
