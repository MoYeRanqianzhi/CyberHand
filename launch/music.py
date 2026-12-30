"""An original, picture-locked score for the 88 bars of Friday Live.

One physical score, two foley performances. All keys and notes below are
new for this cut. The recording guides used to draw meeting waveforms are
never mixed into the soundtrack. The editor reads the shared pre-dub mix
so the waveform on the timeline follows the audible musical accents.
"""
from argparse import ArgumentParser
from functools import lru_cache
from math import cos, sin, sqrt, pi, tau
import gc
import time
from pathlib import Path

import numpy as np
import soundfile as sf
from scipy import signal, ndimage
import pyloudnorm as pyln

from continuity import (CACHE, NATIVE, BAR, BEAT, RATE as R, BARS, FPS, FRAMES,
                        REEL, EDITOR, read)
from resonance import Rack, F, clock, band, ramp, unit, hz, flare, rotor, stone, furnace

AUDIO=CACHE/"sound"
LENGTH=FRAMES*R//FPS
PB=R*BEAT
assert int(PB)==PB==22500
METER=pyln.Meter(R)
# Bass note, close fifths and colours in the middle, and a top pair.
# The last movement steps out of the opening minor centre at the pullback.
VOICES={
    "f":(30, 49,57,64,68,73), "f2":(30, 52,57,61,68,71),
    "a":(33, 52,59,61,66,73), "a2":(37, 52,57,59,64,69),
    "e":(28, 47,56,61,64,71), "e2":(32, 52,59,64,66,73),
    "d":(38, 54,57,61,64,69), "d2":(38, 49,57,61,66,68),
    "b":(35, 50,57,61,64,71), "b2":(35, 54,57,61,62,69),
    "c":(37, 49,56,59,64,68), "c2":(37, 49,56,59,63,68),
    "g":(31, 50,57,59,62,69), "s":(28, 50,57,59,66,71),
    "h":(35, 51,57,61,66,68), "open":(33, 52,57,61,68,71),
}
MAP=[
    "f f2 d e2 a",                          # 0   The unsent invite
    "f a2 d b e f2 e2",                     # 5   Media and guide
    "d a2 b f e2 a",                        # 12  A curve moves
    "d b c f",                               # 18  A studio in motion
    "d2 a e",                                # 22  Opening film
    "f2 b d e2 c d s",                      # 25  Edit suite
    "f f2 b e2 f2 d c b2 c2",               # 32  Run
    "d2 d e2 c2 b",                         # 41  One exception
    "f2 e2 d s",                             # 46  Correct a field
    "a e2 d2 a2 f b e",                     # 50  Cleared
    "a d2",                                  # 57  Begin
    "f2 f",                                  # 59  Macro
    "b d2 c f2 d e",                         # 61  Read, edit, test
    "a a2",                                  # 67  Build
    "d2 a2 b e2 f2 d",                      # 69  Interfaces
    "b2 c s",                                # 75  Release draft
    "a d2 f2 e2 b d open a2 a a",            # 78  Many screens
]
CHANGES=" ".join(MAP).split()
assert len(CHANGES)==BARS
HARM=[VOICES[id] for id in CHANGES]


def put_at(track,time_s,sample,pan=0.,gain=1.):
    n=round(R*time_s)
    if n>=len(track) or n+len(sample)<=0:return
    a=max(0,-n)
    b=min(len(sample),len(track)-n)
    data=sample[a:b]
    if data.ndim==1:
        ang=(1.+max(-1.,min(1.,pan)))*pi/4
        track[n+a:n+b,0]+=data*(gain*cos(ang))
        track[n+a:n+b,1]+=data*(gain*sin(ang))
    else:
        track[n+a:n+b]+=gain*data


def seconds(bar,step=0):
    """Step positions are in sixteenths, including deliberate drags."""
    return (4*bar+step/4)*BEAT


def times():
    return np.arange(LENGTH,dtype=np.float64)/R


def mask(t,first,start,end,last):
    return (ramp(t,first,start)*ramp(t,last,end)).astype(F)


def stereo():
    return np.zeros((LENGTH,2),dtype=F)


class Print:
    """A stereo send and one feedback-free tap that trades sides."""
    def __init__(self,seed):
        self.rack=Rack(seed)
        self.return_=np.zeros(LENGTH,dtype=F)
        self.buses={}

    def channel(self,name):
        if name not in self.buses:self.buses[name]=stereo()
        return self.buses[name]

    def put(self,name,at,sample,level,pan=0.,wet=0.,repeat=0.):
        track=self.channel(name)
        put_at(track,at,sample,pan,level)
        if wet:
            n=round(at*R)
            j=max(0,-n)
            k=min(len(sample),LENGTH-n)
            if k>j:self.return_[n+j:n+k]+=sample[j:k]*(level*wet)
        if repeat:
            dark=band(sample,390,5200)
            put_at(track,at+.75*BEAT,dark,-.69*pan,level*repeat)
            put_at(track,at+1.5*BEAT,dark,.62*pan+.16,level*repeat*.37)

    def room(self,decay=2.17):
        impulse=self.rack.room(decay)
        out=stereo()
        for i in range(2):
            out[:,i]=signal.oaconvolve(self.return_,impulse[:,i])[:LENGTH]
        return band(out,135,10200)

    def sweep(self,at,length,level,pan=(-.71,.71),up=True,bright=1.):
        air=self.rack.wind(length,up,bright)
        p=np.linspace(*pan,len(air),dtype=F)
        # Channel energy stays constant while crossing the centre.
        section=np.column_stack((air*np.sqrt(.5-.5*p),air*np.sqrt(.5+.5*p)))
        self.put("moves",at-length if up else at,section,level)


class Score(Print):
    def __init__(self):
        super().__init__(284418)
        self.hits=[]
        self.rng=np.random.default_rng(88307)

    def play(self,channel,bar,step,sample,level,pan=0.,wet=0.,repeat=0.):
        self.put(channel,seconds(bar,step),sample,level,pan,wet,repeat)

    def ensemble(self):
        r=self.rack
        # An open bridge sustains only in arcs, leaving rests for the
        # individual keys and handoffs. Never loop a backing performance.
        for start,stop,level,voices,open_ in [
            (0,3,.028,(2,3,5),0),(3,5,.033,(2,3,4),0),
            (6,10,.028,(1,3,4),0),(10,12,.042,(2,3,5),1),
            (12,16,.028,(2,3,4),0),(16,22,.046,(1,2,4,5),1),
            (22,25,.069,(1,2,3,4,5),1),(26,29,.018,(2,4),0),
            (29,32,.040,(1,3,4),1),(35,39,.031,(1,2,4),0),
            (39,40,.034,(2,3),0),(41,44,.019,(2,5),0),
            (45,50,.037,(1,2,4),1),(50,55,.048,(1,2,3,5),1),
            (55,57,.056,(2,3,4),1),(57,58,.056,(1,2,3,4,5),1),
            (59,61,.024,(2,3,5),0),(63,67,.035,(1,2,4),0),
            (67,69,.063,(1,2,3,4,5),1),(69,74,.034,(2,4,5),1),
            (75,77,.027,(2,3,4),0),(77,78,.044,(1,2,3,5),1),
            (78,82,.045,(1,2,3,4,5),1),(82,86,.068,(1,2,3,4,5),1),
            (86,87,.032,(2,3,5),0),
        ]:
            for bar in range(start,stop):
                for k in voices:
                    note=HARM[bar][k]
                    dur=BAR*(.88 if bar==stop-1 else 1.)
                    x=r.arco(note,dur,open_)
                    pan=(.31,-.6,.155,.762,-.34,.36)[k]
                    self.put("strings",seconds(bar)-.067+k*.007,x,level*(1-.05*k),pan,.47)
        # Chopped unison stabs. The score opens up on the beat of the
        # inner film and again when all the screens come into focus.
        for bar in [11,14,17,18,19,20,21,22,23,24,29,30,31,34,38,46,48,49,
                    50,51,52,53,54,55,56,57,64,66,67,69,70,71,72,73,74,78,79,80,81,82,83,84,85]:
            huge=bar in [22,23,24,50,57,67,82,83,84,85]
            stabs=[(0,2.76,1.),(12,.61,.63)] if huge else [
                [(2,.56,.89),(6,.74,1.),(12,.61,.72)],
                [(0,.94,.91),(9,.35,.83),(11,.72,.64)],
                [(3,.57,.77),(10,.56,.93)],
                [(2,.56,.75),(7,.86,.75),(13,.49,.67)]][bar%4]
            if bar in (21,31,49,66,74,81):stabs=[(0,.78,.83),(6,.58,.74)]
            for start,dur,gain in stabs:
                for i in [1,2,3,4]:
                    p=HARM[bar][i]
                    self.play("saws",bar,start+.021*i,r.brass(p,dur,not huge),
                              (.063 if huge else .046)*gain,(-.4,.46,-.28,.73)[i-1],.25)
        # A small countermotion in the lower strings runs contrary to the
        # sequence of moving glass. These notes are below the title register.
        for bar,k in [(21,42),(22,50),(23,49),(24,47),(31,45),(38,44),
                      (48,42),(49,40),(55,42),(57,45),(66,47),(67,49),
                      (78,45),(79,50),(80,49),(81,47),(82,50),(83,54),(84,52),(85,49)]:
            self.play("strings",bar,0,r.arco(k,1.53,1),.072,-.21,.22)

    def rhythm(self):
        r=self.rack
        thump=[r.blow(0),r.blow(1)]
        claps=[r.backbeat(i) for i in range(4)]
        # Each pattern is one bar. Quarter notes only take over the floor
        # when the camera has the largest distance to cover.
        cells={
            ".":([],[]),"o":([0],[]),"s":([0,10],[8]),
            "v":([0,6,11],[4,12]),"x":([0,3,7,10],[4,12]),
            "k":([0,4,8,12],[4,12]),"d":([0,4,7,8,12,15],[4,12]),
            "h":([0,7,10],[8]),"r":([0,3,6,11,14],[4,12]),
            "u":([0,6,8,14],[4,12]),"g":([0,6,12],[8]),"l":([0,6],[4]),
            "t":([0,4,8,11,13],[4,8,10,12,13,14]),
        }
        patterns=["o.s.g","vx.svxl","uxvghl","kdkt","kkg","ovxgukl",
                  "hxvuxkgl.","..s.g","hxvt","kdvukdl","o.","o.","hvxgrl",
                  "o.","vxuvkl","s.l","vxudhlso.."]
        arr="".join(patterns)
        assert len(arr)==BARS
        for bar,pat in enumerate(arr):
            kicks,snares=cells[pat]
            # The user can hear the move from desktop to script: let
            # the small resonant shells carry these bars. Under the
            # written test, keep room for the actual keyed cadence.
            if bar in (26,27,28,33,34,35,36,37,38,61,62,63,64,65,66):
                snares=[] if bar in (26,33,36,61,62,63,65) else [8]
            if bar in (61,62,63):
                kicks=[0,10] if bar!=62 else [6]
            loud=bar in range(18,25) or bar in range(49,58) or bar in range(78,86)
            soft=bar in (0,2,4,6,8,25,32,34,39,43,45,59,61,75,77)
            size=.68 if soft else (1.03 if loud else .89)
            if bar==40 or pat==".":continue
            for j,step in enumerate(kicks):
                v=1. if step%4==0 else (.57 if step in [3,7,15] else .79)
                at=seconds(bar,step)
                self.hits.append((at,v*size))
                self.put("kit",at,thump[int(not soft and v>.71)],size*.412*v)
                self.put("kit",at-.001,r.tap(2,.69),.086*v,0,.047)
            for j,step in enumerate(snares):
                full=step in [4,8,12]
                level=size*(.218 if full else .138)
                self.play("kit",bar,step+.041,claps[(bar//5)%3],level,.066,.137)
                self.play("kit",bar,step-.027,claps[3],level*.43,-.24,.12)
                if full and loud:self.play("kit",bar,step+.11,r.tap(1),.102,.28,.23)
            # Shuffle and play alternations on a brushed metal strip. The
            # denser cuts gain an additional high, syncopated counterline.
            m=[2,6,10,14] if pat not in ("o","l") else [2,6]
            if pat in ["k","d","r","x","t"]:m+=[1,5,7,11,13,15]
            if soft:m=m[::2]
            if bar in [0,25,39,57,59,61,62,63,67,85]:m=[]
            for step in m:
                heavy=step%4==2
                open_=heavy and (step==14 or loud and step in [6,10])
                sample=r.metal(.21 if open_ else self.rng.uniform(.048,.112),int(soft))
                amp=(.094 if heavy else .048)*size*self.rng.uniform(.76,1.)
                self.play("kit",bar,step+(.102 if step%2 else .008),sample,amp,
                          .51*sin(bar+step*1.7),.17)
            if bar in [5,10,11,12,13,14,15,17,18,19,20,23,26,27,29,30,32,33,
                       35,36,37,38,46,47,48,50,51,53,55,62,63,64,65,69,70,73,79,80,82,83]:
                for j,step in enumerate([0,3,5,9,11,14]):
                    self.play("rails",bar,step+.043*(j%3),r.tap(0,1+.13*(j%3)),
                              .047+.023*(j%2),cos(.97*j+bar)*.73,.09)
            # The bass shares the root selection but deliberately avoids
            # punching on every kick. Leave room for its attack in the mix.
            line={
                "o":[(0,2.,1.)],"s":[(0,1.65,.92),(10,1.06,.69)],
                "g":[(0,1.25,.86),(6,.62,.74),(12,.71,.92)],
                "h":[(0,1.38,.94),(7,.43,.6),(10,.88,.91),(14,.46,.73)],
                "l":[(0,1.09,1.),(6,.62,.7)],
                "v":[(0,.84,.83),(6,.44,1),(9,.38,.69),(11,.69,.91)],
                "x":[(0,.58,.93),(3,.48,.79),(7,.71,.81),(10,.67,.92),(14,.34,.49)],
                "u":[(0,1.31,.93),(6,.31,.72),(8,.72,.84),(11,.42,.64),(14,.41,.63)],
                "r":[(0,.54,.94),(3,.39,.62),(6,.67,.88),(11,.69,.93),(14,.36,.71)],
                "t":[(0,.67,.93),(4,.68,.92),(8,.47,.81),(11,.35,.63)],
            }.get(pat,[(0,.8,1.),(4,.7,.81),(7,.23,.53),(8,.81,.94),(12,.42,.79),(14,.37,.66)])
            for j,(pos,dur,amp) in enumerate(line):
                k=HARM[bar][0]
                if pos in (3,11,14) and (j+bar)%3==1:k+=12
                glide=HARM[bar+1][0]-k if bar in (11,19,31,38,52,56,65,73,80,83) and j==len(line)-1 else 0
                groove=.51 if bar in [61,62,63] else 1.
                self.play("bass",bar,pos+.034,r.sub(k,dur,int(loud),glide),
                          .266*size*amp*groove,0,0)

    def themes(self):
        """The glass melody is handed between registers like the slide."""
        r=self.rack
        # Pitches in each phrase are explicit. Long dots are silence. The
        # release answers a rising opening question with a longer descent.
        phrases=[
            (0,.129, [(0,73,1.04),(6,76,.66),(11,68,.83),(18,71,.52),(21,69,.93)]),
            (3,.098, [(2,68,.71),(9,71,.36),(13,73,.5),(20,76,1.05)]),
            (5,.114, [(0,78,.82),(7,76,.55),(10,73,.32),(14,69,.55),(19,71,1.31)]),
            (8,.071, [(2,74,.71),(6,73,.94),(15,69,.48),(18,68,.83),(25,71,.63)]),
            (10,.089,[(0,73,.48),(3,76,.39),(8,78,.69),(14,73,.53),(17,71,.76),(24,68,.41)]),
            (12,.106,[(0,66,.62),(3,69,.4),(6,73,.72),(10,76,.43),(15,78,.56),
                       (18,76,.34),(23,73,.82),(30,71,.72),(35,69,.63),(40,66,.58),(45,62,.81)]),
            (16,.117,[(2,64,.5),(5,68,.51),(8,71,.81),(15,73,.72),(21,76,.82),(29,81,.63)]),
            (18,.133,[(0,78,1.14),(6,81,.64),(11,73,.82),(18,76,.44),(21,74,1.21),
                       (30,71,.74),(36,68,.65),(39,73,.44),(47,76,.51),(51,78,.81)]),
            (22,.128,[(0,81,1.59),(10,78,.93),(19,76,1.18),(24,73,.69),(30,71,1.51)]),
            (26,.089,[(1,62,.33),(6,66,.56),(12,69,.73),(18,73,.57),(21,69,.39),(25,66,.71)]),
            (29,.106,[(0,68,.61),(3,71,.44),(6,73,.69),(14,76,.42),(18,78,1.18),(26,69,.66),
                       (31,66,.66),(36,64,.63),(39,62,.5)]),
            (33,.078,[(2,73,.41),(6,69,.41),(11,61,.54),(16,62,.58),(21,66,.47),(31,71,.44)]),
            (37,.101,[(0,73,.74),(5,69,.6),(9,64,.41),(20,68,.74),(26,71,.54),(32,74,.83)]),
            (41,.087,[(0,78,.84),(9,73,.79),(16,64,.53),(19,66,.51),(27,69,.76)]),
            (44,.095,[(3,68,.64),(6,71,.54),(8,75,.82),(19,74,.68),(26,71,.56)]),
            (46,.094,[(0,78,.61),(3,73,.6),(7,76,.52),(10,69,.91),(20,68,.49),(27,71,.51),
                       (32,74,.74),(35,76,.51),(38,78,.66),(42,81,.41),(51,78,.49),(54,76,.33)]),
            (50,.137,[(0,81,.86),(6,85,.75),(11,76,.89),(18,80,.61),(21,78,1.03),
                       (30,76,.48),(34,73,.49),(38,69,.91),(44,66,.77),(50,69,.52),(55,71,.78),(61,73,.54)]),
            (54,.118,[(0,76,.79),(5,73,.49),(8,78,.77),(14,76,.41),(19,74,.63),(25,71,.55),
                       (28,66,.57),(34,68,.6),(39,71,.63),(46,73,1.66)]),
            (57,.129,[(0,81,2.),(10,76,.52),(14,73,1.5)]),
            (59,.103,[(1,61,.89),(4,64,.6),(12,68,.97),(21,69,.74)]),
            (61,.091,[(0,71,.66),(3,69,.61),(10,66,.73),(16,62,.66),(23,66,.49),(26,69,.61),
                       (33,68,.4),(40,71,.54),(43,73,.41),(51,76,.61),(60,73,.39)]),
            (65,.108,[(1,74,.73),(10,73,.49),(13,69,.45),(18,68,.42),(22,71,.81)]),
            (67,.123,[(0,73,.86),(6,76,.69),(11,68,.94),(18,71,.57),(21,69,1.13)]),
            (69,.108,[(0,66,.66),(3,69,.61),(6,73,.41),(11,76,.43),(16,73,.85),(23,69,.59),
                       (29,71,.31),(34,74,.75),(41,73,.48),(44,71,1.)]),
            (72,.121,[(0,68,.44),(5,71,.63),(10,73,.57),(14,76,.5),(19,78,.68),(23,76,.53),
                       (29,73,.41),(36,69,.76),(42,66,.54)]),
            (75,.085,[(0,62,1.17),(10,66,.91),(17,68,.81),(24,71,.93),(31,76,.67)]),
            (78,.129,[(0,73,.68),(6,76,.63),(11,68,.81),(18,73,.66),(21,69,1.06),
                       (30,66,.51),(35,69,.59),(40,73,.72),(46,76,.63),(52,80,.51),(57,83,.95)]),
            (82,.149,[(0,83,.71),(6,81,.58),(11,78,.86),(18,81,.62),(21,78,.96),
                       (29,76,.62),(32,85,1.32),(42,81,.72),(51,76,1.25)]),
            (86,.16, [(0,73,.75),(4,76,.64),(10,81,1.96)]),
        ]
        for bar,amp,events in phrases:
            for n,(step,pitch,length) in enumerate(events):
                pan=.32*sin(step*.83+bar)
                soft=bar in (0,3,8,26,33,41,44,57,59,61,67,75,86)
                if soft or n%3==0:
                    self.play("glass",bar,step,r.mallet(pitch,length*1.21,2 if soft else 1),
                              amp*(1 if soft else .88),pan,.44,.31)
                if not soft:
                    self.play("reed",bar,step+.019,r.reed(pitch-12,length*.4,.63,.037 if n%3 else 0.),
                              amp*.91,pan*.21,.23,.19)
                    if n%3:
                        self.play("glass",bar,step,r.mallet(pitch,length,0),amp*.55,-pan,.42,.18)
                if bar in (18,22,50,54,78,82) and n%2==0:
                    self.play("reed",bar,step,r.brass(pitch-12,length),amp*.53,-pan,.26)
        # A bank of bouncing contacts trades left and right. Accelerate
        # across cuts near the end without repeating the opening melody.
        for bar in [1,4,5,6,7,10,11,12,13,14,15,16,17,18,19,20,23,26,27,28,29,30,
                    32,33,34,35,36,37,38,43,45,46,47,48,50,51,52,55,56,59,60,
                    61,62,63,64,65,69,70,71,72,73,74,76,77,78,79,80,81,82,83]:
            seq=([0,3,5,6,9,11,14,15] if bar%3==0 else
                 [1,2,4,7,9,10,13,15] if bar%3==1 else [0,2,5,8,9,11,13,14])
            thin=bar in (1,4,7,23,26,28,32,35,43,59,60,61,62,63,76,77)
            if thin:seq=seq[1::2]
            if bar in [17,20,30,38,48,65,74,80,81]:seq=list(range(16))
            for j,offset in enumerate(seq):
                i=[1,3,4,5,3,2,5,4][(j+bar)%8]
                note=HARM[bar][i]+12
                v=.024 if thin else .039
                self.play("keys",bar,offset+.032*(j%2),r.reed(note,.082,.41),
                          v*(1+.29*cos(j*1.4)),.58*sin(j*1.48+bar),.32,.15)

    def arcs(self):
        r=self.rack
        for bar,width,amt in [(5,1.74,.12),(10.5,1.51,.096),(12,.83,.15),
            (18,1.94,.155),(20,1.43,.17),(22,3.52,.23),(29,1.16,.113),
            (32,1.74,.18),(36,.68,.073),(39,1.3,.13),(41,.78,.10),
            (46,1.26,.153),(50,2.23,.223),(57,2.75,.232),(59,.83,.139),
            (61,1.44,.111),(67,1.72,.183),(69,.67,.082),(75,1.55,.102),
            (78,3.31,.17),(82,2.1,.207),(84,2.87,.29),(86,1.05,.107)]:
            # Give the custom trajectory-based flybys the front of the
            # stereo image. Retain swells on only the widest transitions.
            amt*=.86 if bar in (22,50,57,78,82,84) else .58
            self.sweep(seconds(bar)-.024,width,amt,(-.73,.62) if bar%2 else (.73,-.63))
            if amt>.145:
                self.sweep(seconds(bar),min(2.37,width*1.2),amt*.73,(.4,-.83),False)
        for bar,level in [(0,.163),(5,.132),(12,.159),(18,.19),(22,.273),(25,.114),
                          (32,.16),(39,.106),(41,.104),(46,.149),(50,.223),(57,.234),
                          (59,.15),(61,.135),(67,.197),(75,.121),(78,.19),(82,.182),
                          (84,.296),(86,.148)]:
            self.play("moves",bar,0,r.gravity(HARM[bar][0],2.08),level,0,.092)
        for bar in (21,31,49,66,77,81,83):
            for i in range(8):
                step=8+i
                amp=.041+.073*(i/7)**1.8
                self.play("rails",bar,step,r.tap(2,.48+.43*i/7),amp,
                          .48*cos(i*.73),.19)
                if i>=4:
                    self.play("rails",bar,step+.5,r.metal(.093),amp*.5,.36*sin(i*1.4),.13)

    def gesture(self):
        """A faster hand-off and a half-time final answer. The crescendo
        is pitched in octaves, then all motion breaks at the full cursor.
        """
        r=self.rack
        for at,key,span,gain in [(18,30,2.4,.054),(22,38,4.0,.076),(32,30,1.95,.051),
            (50,33,2.3,.068),(67,33,2.6,.048),(78,33,3.61,.046),(84,33,8.6,.124)]:
            self.put("moves",seconds(at)-span-.19,rotor(r,key,span),gain)
        for bar,steps in [(17,[6,9,12,13,14]),(18,[0,3,6,11,14]),(19,[0,1.5,3,6,9,12,14]),
            (20,[0,3,5,8,11,12,14,15]),(21,[0,2,5,7,9,11,12,13,14]),
            (46,[0,3,6,8,11,14]),(48,[0,5,7,9,11,14]),(49,[0,1.5,3,5,6,9,11,12]),
            (78,[3,6,9,14]),(79,[0,3,6,10,11,13]),(80,[0,3,5,6,10,11,13,14]),
            (81,[0,2,6,7,9,11,14]),(82,[0,3,6,8,11,13]),(83,[0,2,3,6,7,9,10,11])]:
            for i,step in enumerate(steps):
                note=HARM[bar][1+i%3]-12
                self.play("rails",bar,step-.084,stone(r,note,int(i%3==1)),
                          .124 if i%3==0 else .089,.51*sin(4*i+bar),.212)
        for bar,gain,notes in [
            (12,.071,[(0,66,1.),(5,69,.59),(11,73,.69),(18,71,1.)]),
            (18,.108,[(0,66,1.39),(6,69,.63),(11,61,1.6),(18,64,.52),(21,62,1.56)]),
            (21,.097,[(0,64,.37),(2,66,.33),(5,69,.36),(8,73,.65)]),
            (22,.128,[(0,81,1.8),(10,78,1.34),(19,76,.97),(24,73,1.24),(30,71,2.19)]),
            (29,.093,[(0,68,.48),(3,71,.58),(6,73,.8),(14,76,.84),(18,78,1.38)]),
            (50,.106,[(0,69,1.24),(6,73,.75),(11,64,1.4),(18,68,.54),(21,66,1.51)]),
            (54,.095,[(0,76,.64),(5,73,.56),(8,78,.69),(14,76,.6),(19,74,.78),(25,71,1.15)]),
            (67,.068,[(0,61,1.72),(6,64,.68),(11,56,.92),(18,59,.65),(21,57,1.4)]),
            (78,.102,[(0,73,.99),(6,76,.53),(11,68,.93),(18,73,.8),(21,69,1.18)]),
            (82,.121,[(0,71,1.29),(6,69,.71),(11,66,.92),(18,69,.78),(21,66,1.22)]),
            (84,.152,[(0,73,2.19),(10,69,1.32),(19,64,1.67)]),
        ]:
            for j,(step,n,duration) in enumerate(notes):
                self.play("saws",bar,step+.043,flare(n,duration,1.12),gain,
                          .18*sin(j*5),.32,.158)
        for bar,gain in [(5,.094),(12,.093),(18,.141),(22,.205),(32,.13),
                         (50,.181),(57,.174),(67,.164),(78,.184),(82,.206),(84,.362)]:
            self.play("moves",bar,0,furnace(r,HARM[bar][0]),gain,-.062,.27)
        # Metallic top rail on the large reveal, with a second impact
        # at half time and no continuous high hat under the final mark.
        for beat in [0,2,4]:
            self.play("kit",84,beat*4,r.metal(1.09),.188-.023*beat,.34,.28)

    def bounce(self):
        # An envelope follower from the kick bus makes room at each hit.
        # Low and high layers recover at different points in the beat.
        shape=np.ones(LENGTH,dtype=F)
        a=clock(.341)
        for t,v in self.hits:
            n=round((t-.011)*R)
            m=max(0,n)
            pulse=1.-v*ramp(a,0,.011)*np.exp(-np.maximum(0.,a-.029)*13.)*ramp(a,.341,.245)
            shape[m:n+len(a)]=np.minimum(shape[m:n+len(a)],pulse[m-n:])
        music=stereo()
        for name,gain,duck in [("strings",1.,.48),("saws",1.,.57),("reed",1.,.21),
                               ("glass",.92,.14),("rails",1.,.13),("kit",1.,0),
                               ("keys",1.,.22),("bass",1.,.74),("moves",1.,.23)]:
            data=self.buses.pop(name)
            music+=data*((1-duck+duck*shape)*gain)[:,None]
        music+=self.room(2.47)*(.95+.05*shape[:,None])
        # The playback monitor narrows to a small, centred loudspeaker.
        # Filter only this cut of the score. Foley in the room stays wide.
        t=times()
        near=mask(t,47.12,48.24,53.7,55.16)
        mono=band(music.mean(axis=1),263,4280,2)
        music=music*(1.-.77*near[:,None])+.76*(near*mono)[:,None]
        # Negative space for the missed time, the successful test, the
        # first screen before the reveal and the short logo cadence.
        for a,b,c,d,amt in [(40.9,41.15,41.22,41.35,.58),(73.61,74.12,75.74,76.95,.73),
                             (82.55,82.87,83.04,83.69,.53),(92.93,93.32,93.68,93.93,.44),
                             (124.52,124.89,125.37,125.68,.64),(144.58,145.09,145.59,146.19,.43),
                             (156.75,157.16,157.49,157.503,.89)]:
            music*=(1.-amt*mask(t,a,b,c,d))[:,None]
        music*=ramp(t,0,.003).astype(F)[:,None]
        return band(music,22)


def score():
    from section import arrange
    start=time.monotonic()
    music=Score()
    music.rhythm()
    music.ensemble()
    music.themes()
    music.arcs()
    music.gesture()
    arrange(music,HARM)
    base=music.bounce()
    save("ensemble",base)
    print("Shared performance",round(time.monotonic()-start,2),"s",flush=True)


def save(name,data):
    assert data.shape==(LENGTH,2) and np.all(np.isfinite(data))
    AUDIO.mkdir(parents=True,exist_ok=True)
    sf.write(AUDIO/(name+".wav"),data,R,subtype="FLOAT")
    print(name,round(METER.integrated_loudness(data),2),"LUFS",round(float(np.max(np.abs(data))),4),"peak",flush=True)
