"""All Hands. Original music in 76 bars for four independent jobs.

The score uses four-sixteenth groups only where a full pulse matters.
Courteous gaps in the writing leave room for a real interaction: a drop
on a track, the moment a brush touches a sheet or a very close keystroke.
All offsets in the performing parts are sixteenths, not seconds.
"""
from math import sin,cos,pi,tau
import time

import numpy as np
from timbre import (R,B,D,F,LENGTH,Desk,band,ramp,clock,hz,
          unit,mono,window,bus,bow,torque,keylight,prism_chord,ribbon,
          record,air_ride,fabric,phase,voice,struck_skin,horn,hammer)
from section import short_bow,drum,flue
from resonance import stone

# Centre D. The bass pedals briefly detach from the upper structure
# when paper becomes film, and the major third does not enter the last
# tonic until the logo settles. Keep the lowest root in the 37–67 Hz band.
VOICING={
    "d":(38,50,57,60,65,76), "d9":(38,53,60,64,69,74),
    "dm":(38,45,53,57,64,72), "f":(29,48,57,62,65,72),
    "fa":(33,48,53,57,64,72), "c":(36,48,55,62,64,72),
    "e":(28,48,55,60,64,74), "g":(31,47,55,62,64,69),
    "b":(35,50,55,57,62,67), "bb":(34,46,53,57,62,76),
    "bb2":(34,53,57,62,65,72), "gm":(31,50,58,62,65,69),
    "a":(33,45,52,55,62,69), "a7":(33,49,52,55,60,69),
    "am":(33,48,55,60,64,69), "ab":(32,48,54,58,63,72),
    "cm":(36,48,55,58,63,74), "ef":(39,51,55,58,65,74),
    "gj":(31,50,55,59,62,74), "em":(28,47,55,59,64,74),
    "h":(35,47,54,57,62,73), "as":(33,52,57,62,64,71),
    "D":(38,50,57,62,66,76), "D2":(38,45,54,59,64,74),
}
SECTIONS=[
    "d9 dm d9",                      # 0–2     the iris and first request
    "bb fa g d9 gm a",               # 3–8     pigment, foreshortening, eyes
    "d dm bb g b c a a7",            # 9–16    production floor and recursion
    "f fa b g",                     # 17–20   input, the three files
    "em a d9 c g bb2 a7",            # 21–27   voice to four desktops
    "D D2 gj as g",                  # 28–32   glass eight, project and data
    "bb c d9",                       # 33–35   curve, handoff, descent
    "dm bb2 c f",                    # 36–39   fan and auditorium
    "cm ab cm ef bb gm ab bb",       # 40–47   command, catalogue and freight
    "c d9 b g am bb2 a",             # 48–54   two entrances and the waveform
    "dm a d9 bb g a D D2 c",         # 55–63   write, compare, test, build
    "gj as",                         # 64–65   release
    "h gj D as em as",               # 66–71   long accelerating dolly
    "D D2 gj D",                     # 72–75   stop, glass and wordmark
]
CHANGES=" ".join(SECTIONS).split()
assert len(CHANGES)==76
HARM=[VOICING[x] for x in CHANGES]


def at(bar,step=0.):
    return (bar+step/16)*D


# Variations in kit, kick placements, backbeats, open-hat velocity and
# bass duration. Each block has its own underlying movement. The workbench
# begins on a broken two, the shop gets a tightly swung four and the
# code room is in half-time. A bar of no kick is a real arrangement gap.
GROOVES={
    "entry":([0,3,9.5],[],.39),
    "paper":([0,7.5,10],[4,12],.42),
    "rush":([0,3,6,10,14],[4,12],.76),
    "roll":([0,4,8,12],[4,12],1.),
    "cut":([0,2.5,7,10,15],[4,12],.81),
    "latch":([0,6,9.5],[4,12],.65),
    "punch":([0,3,6,8,12.5],[4,12],.94),
    "air":([0],[8],.21),
    "meter":([0,3,10],[8],.51),
    "motor":([0,4,8,12],[4,12,15.25],.82),
    "lift":([0,4,8,12],[4,12],.89),
    "drop":([0,6,8,14],[8],.66),
    "hit":([0],[],0.),
    "stop":([],[],0.),
}
ORBIT=[
    "entry stop paper",
    "latch paper meter rush latch air",
    "cut rush cut punch roll roll cut hit",
    "stop paper latch air",
    "stop meter cut motor latch rush air",
    "drop hit paper latch meter",
    "meter rush roll",
    "punch punch roll hit",
    "entry meter motor motor roll cut latch hit",
    "paper latch air paper latch paper stop",
    "meter air cut meter meter rush hit drop hit",
    "latch stop",
    "meter lift lift motor roll rush",
    "drop hit hit stop"
]
KIT=" ".join(ORBIT).split()
assert len(KIT)==len(HARM)


class Music(Desk):
    def __init__(self):
        super().__init__(166722)
        self.kicks=[]
        self.rand=self.rng.uniform

    def note(self,name,bar,step,x,level,pan=0.,wet=.14,delay=0.):
        self.put(name,at(bar,step),x,level,pan,wet,delay,"short" if name in ("drums","metal") else "hall")

    def kit(self):
        r=self.rack
        # Kick and resonant floor tom are separate. Control the duration
        # of the former on each pickup and keep the lower weight centred.
        kicks=[r.blow(0),r.blow(1)]
        rim=[struck_skin(r,j) for j in range(4)]
        click=[r.detent(.56+.14*i) for i in range(5)]
        for bar,kind in enumerate(KIT):
            hits,snare,air=GROOVES[kind]
            if bar in (2,39,54,61,63):continue
            if bar==37:hits=hits[:-1]  # Seat that last kick on the LED cut below.
            if bar==71:hits,snare=[0,4,8],[2,6,9,10]
            for j,step in enumerate(hits):
                # The first clean hit is the opening cursor. Several
                # transitions are on fractional bars, handled below.
                next_=hits[j+1]-step if j+1<len(hits) else 16.-step
                big=(kind in ["punch","motor","lift","roll","drop","rush"] or j==0)
                gain=(.55 if big else .412)*(.61 if next_<2.5 else 1.)*(1. if j==0 else .937)
                if kind in ("paper","air","meter"):gain*=.74
                self.kick(bar,step,kicks[int(big)],gain)
            for j,step in enumerate(snare):
                thin=kind in ("paper","air","latch","meter")
                t=step+(.039 if thin else .012)
                g=.14 if thin else .208
                if step%4:g*=.46
                self.note("drums",bar,t,rim[(bar//3+j)%4],g,-.046,.37)
                # An asymmetric pair of discretely pitched metal contacts
                # gives width without a stock snare/clap double.
                self.note("metal",bar,t-.042,click[1],.5*g,-.63,.22)
                self.note("metal",bar,t+.17,click[3],.37*g,.68,.33)
                if not thin:
                    j=(bar+j)%2
                    self.note("metal",bar,t-(.205 if j==0 else .037),
                              voice("hands",j),g*.59,.08,.38)
            if air:
                loud=kind in ("roll","lift","motor")
                steps=([1,2,3,5,6,7.5,9,10,11,12.5,14,15] if loud else
                       [2,5,6,8.5,10,13,14] if bar%2 else [1,2,6,7,9,10,14,15])
                if kind=="air":steps=[2,7,8,14]
                for j,step in enumerate(steps):
                    if bar==71 and step>9:continue
                    s=step+.054*(step%2)+self.rand(-.018,.042)
                    open_=step%4==2
                    v=.098 if open_ else .064
                    length=self.rand(.127,.266) if open_ else self.rand(.043,.085)
                    self.note("metal",bar,s,r.metal(length,int(not open_)),
                              v*air*self.rand(.74,1.17),.59*sin(2.58*j+bar),.19)
            # A pendulum of pitched ceramic drums against the backbeat.
            if kind not in ("stop","air","hit"):
                for j,step in enumerate([1.5,5,9,14] if bar%2==0 else [3,6,11,14.5]):
                    if bar==71:continue
                    root=HARM[bar][0]
                    note=root+(12 if j%3==0 else 24)+(7 if j==2 else 0)
                    x=stone(r,note) if j%2 else drum(r,note,.52,.66)
                    self.note("drums",bar,step+self.rand(-.023,.044),x,
                       (.106 if j else .143)*(.5+air*.48),.62*cos(j*1.923+.53),.29)
        for bar,step,gain in [(2,8,.381),(2,14,.306),(22,12,.37),(24,10,.31),
              (27,7,.284),(30,8,.369),(31,12,.391),(37,12,.464),
              (39,8,.32),(41,12,.422),(46,12,.44),(48,8,.41),(54,4,.389),
              (55,12,.467),(61,8,.629),(61,14,.393),(63,4,.393),(74,12,.301)]:
            self.kick(bar,step,kicks[int(gain>.39)],gain)
        assert len(set(t for t,_ in self.kicks))==len(self.kicks)
        for bar,start,stop,root in [(5,12,16,43),(8,6,15,40),(12,8,16,46),(16,2,12,44),
                                (22,9,12,45),(24,12,16,43),(27,8,14,45),(32,5,9,43),
                                (35,1,8,45),(37,7,12,43),(41,9,15,43),(45,12,16,46),
                                (60,9,16,40),(65,9,14,41),(70,7,16,48),(71,3,11.75,47)]:
            length=stop-start
            for j in range(int(length*1.5)):
                k=j/(length*1.5)
                s=start+length*(1-(1-k)**1.23)
                x=drum(r,root+int(k*13),.68,.361)
                self.note("drums",bar,s,x,(.067+.124*k)*(.61 if j%2 else 1),
                    .72*sin(j*.919),.32)

    def kick(self,bar,step,hit,level):
        self.note("drums",bar,step,hit,level,0,.033)
        self.kicks.append((at(bar,step),min(.98,level*1.83)))
        # The quiet octave onsets give the bass drum definition on phone
        # speakers but leave space for finger and cymbal transients.
        self.note("drums",bar,step,band(hit,100,4800),level*.329,0,.11)

    def bottom(self):
        # Relative pitch and duration vary at every splice. The octave
        # pickups are short enough to make the following downbeat feel
        # early without moving it off the photographed contacts.
        cells={
         "entry":[(0,0,2.16),(10,12,.52),(13,7,.44)],
         "paper":[(0,0,.95),(6,7,.42),(10,12,.55)],
         "air":[(0,0,2.85)],
         "hit":[(0,0,2.3)],
         "rush":[(0,0,.63),(3,12,.37),(6,0,.66),(9,7,.36),(11,12,.52),(14,0,.46)],
         "roll":[(1,0,.61),(5,0,.58),(9,0,.31),(10.5,12,.29),(13,7,.611)],
         "lift":[(0,0,.88),(4,0,.76),(8,7,.65),(11,12,.29),(13,0,.61)],
         "motor":[(.5,0,.85),(5,12,.32),(6.5,0,.46),(9,0,.5),(11,12,.21),(13,7,.55)],
         "cut":[(0,0,.61),(3,12,.41),(7,0,.82),(11,12,.32),(13,7,.29),(15,0,.214)],
         "latch":[(0,0,1.11),(6,7,.49),(9.5,0,.88),(14,12,.39)],
         "meter":[(0,0,1.31),(6,0,.32),(10,12,.64),(13,7,.32)],
         "punch":[(0,0,.47),(3,12,.4),(6,7,.35),(8,0,.79),(12.5,12,.38),(14.5,0,.26)],
         "drop":[(0,0,1.17),(6,12,.46),(8,0,1.39),(14,7,.37)],
         "stop":[]}
        for bar,kind in enumerate(KIT):
            quote=cells[kind]
            if bar in [2,39,54,61,63]:quote=[]
            if bar==71:quote=[(0,0,.65),(4,7,.76),(8,12,.71)]
            if bar==74:quote=[(0,0,2.66)]
            root=HARM[bar][0]
            for j,(step,disp,duration) in enumerate(quote):
                note=root+disp
                glide=0
                if j==len(quote)-1 and bar in (4,7,12,15,18,22,24,26,30,32,35,40,42,43,49,57,60,68,70):
                    glide=HARM[bar+1][0]-note
                v=.327 if disp==0 else .229
                if kind in ("paper","air"):v*=.71
                if 66<=bar<=72:v*=1.103
                self.note("bass",bar,step,torque(note,duration,1.31 if kind in ("cut","motor","drop") else .721,glide),v,0,.017)
        for b,step,n,d in [(2,8,38,1.24),(22,12,45,1.14),(27,11,45,.79),
               (30,8,43,1.1),(35,8,38,.76),(37,12,46,1.15),(39,8,41,.71),
               (46,12,32,.68),(54,4,33,1.12),(55,12,38,1.),(61,8,38,1.69),
               (63,4,36,1.57),(65,7,33,.55),(75,0,38,2.85)]:
            self.note("bass",b,step,torque(n,d,1.14),.296,0,.03)

    def bowing(self):
        # Acoustic fronts are positioned a few milliseconds ahead of the
        # electronic pulse to compensate for rosin contacting a string.
        for b in [2,3,4,5,6,7,9,10,11,12,13,14,15,19,22,23,24,25,26,27,28,30,
                  31,32,33,34,35,36,37,38,42,43,44,51,52,56,57,58,59,60,62,
                  64,66,67,68,69,70,71]:
            table=HARM[b]
            fast=b in (6,9,10,11,13,14,15,23,24,26,27,34,35,36,37,43,57,58,60,67,68,69,70,71)
            a=([0,3,5,6,9,11,12,14] if b%2 else [0,2,3,6,8,10,13,15]) if fast else [0,3,6,11,13]
            for j,step in enumerate(a):
                if b==71 and step>10 or b==2 and step<8:continue
                slot=([1,2,4,2,1,3,4,3] if b%2 else [2,3,1,4,2,4,3,1])[j]
                key=table[slot]
                if slot>2 and j%3==2:key-=12
                accent=j in (0,3,4)
                x=bow(key,.24 if accent else .141,-.45+.24*slot,True)
                amp=(.134 if fast else .102)*(1.13 if accent else .78)
                if b>=66:amp*=1.34
                self.note("bows",b,step-.106+self.rand(-.029,.023),x,amp,wet=.39)
                if fast and accent:
                    self.note("bows",b,step-.062,short_bow(self.rack,key+12,.154),.065,
                              -.54 if j%2 else .48,.29)
        for start,end,gain in [(0,2,.056),(2,5,.076),(5,9,.112),(11,15,.078),(15,17,.119),
              (17,20,.05),(20,22,.057),(22,25,.093),(25,28,.123),(28,30,.148),
              (30,33,.058),(33,36,.095),(36,40,.142),(44,48,.068),(50,54,.116),
              (55,57,.068),(59,64,.151),(64,66,.071),(66,72,.151),(72,76,.159)]:
            for b in range(start,end):
                voices=(2,3,4,5) if gain>.113 else (1,3,5)
                for j,i in enumerate(voices):
                    key=HARM[b][i]
                    x=bow(key,D*(.777 if b==end-1 else 1.02),[.18,-.59,.76,-.36][j])
                    self.note("sustain",b,-.73+j*.08,x,gain*(.77 if i>3 else 1.),wet=.31)
                if gain>.1:
                    n=HARM[b][1]-(12 if b>=66 else 0)
                    self.note("sustain",b,-.39,self.rack.arco(n,1.435,1),.106,-.22,.321)

        # Brass belongs to the big moves: the desk reveal, the stage,
        # the actual test result and the accelerating final pullback.
        for b,step,d,accent in [(8,9,1.56,0),(9,0,1.65,1),(12,7,2.08,0),
                (13,0,1.86,1),(22,12,1.48,1),(24,6,1.34,1),(26,0,2.68,0),
                (28,0,3.65,0),(29,0,3.11,1),(34,6,1.92,0),(35,8,1.52,1),(36,0,3.68,0),
                (37,12,2.71,1),(38,8,2.08,1),(60,4,2.26,0),(61,8,1.87,1),
                (66,0,3.71,0),(67,0,3.7,0),(68,0,2.46,1),(69,0,3.87,0),
                (70,0,3.86,0),(71,0,2.49,0),(72,0,3.64,1),(73,0,3.71,0),
                (74,0,3.12,1),(75,0,2.4,0)]:
            for j,n in enumerate((HARM[b][0]+12,HARM[b][2],HARM[b][3])):
                x=horn(n,d*B,not accent)
                self.note("sustain",b,step-.42+j*.067,x,.086 if j==0 else .055,
                          (-.36,.52,.19)[j],.49)

    def chord(self):
        for b in [0,3,6,7,8,9,10,11,12,13,14,15,17,19,22,23,24,25,26,27,28,29,30,31,32,33,
                  34,35,36,37,38,39,41,42,43,44,45,46,47,49,50,51,52,53,55,57,58,59,
                  60,61,62,63,64,66,67,68,69,70,71,72,73,74]:
            long=b in [0,8,17,23,26,28,29,36,37,38,39,47,50,53,61,62,63,66,68,69,70,72,73,74]
            accents=([(0,3.52,1.)] if long else
                  [(0,1.12,.93),(6,.43,.85),(11,.61,.74)] if b%2 else
                  [(2,.65,.87),(7,.38,.59),(10,.56,.94),(14,.32,.67)])
            if b in (61,63):accents=[(8 if b==61 else 4,1.875,.96)]
            if b==71:accents=[(0,1.8,1.),(8,.5,.97)]
            if b==38:accents=[(8,1.85,1.)]
            if b in (3,7,17,22,30,47,51,55,66):gain=.029
            elif long:gain=.069 if b<66 else .089
            else:gain=.049
            for s,d,m in accents:
                for i in (1,2,3,4):
                    key=HARM[b][i]
                    x=prism_chord(key,d,long)
                    self.note("chord",b,s+i*.019,x,gain*m,(-.5,.46,-.27,.76)[i-1],.322)
            if b in (6,8,15,24,27,28,29,35,36,37,38,51,53,61,62,67,68,69,70,71,72,73,74):
                for j in (1,3,5):
                    t=.79 if b in (61,71) else 1.37
                    x=flue(self.rack,HARM[b][j],t,.87)
                    self.note("chord",b,7 if b==61 else -.47,x,.057 if b>=67 else .038,
                              [-.48,.66,.14][j//2],.48)

    def lead(self):
        # A five-point figure: contact, upward reach, a late short reply,
        # a low pickup and the high release. The last variation lengthens
        # the high note when the wall becomes one large cursor.
        phrase={
          0:[(1,74,.49),(3.5,81,.34),(7,77,.72),(10,69,.41),(12,76,1.14)],
          1:[(6,69,.46),(10.5,65,.53)],
          2:[(8,62,.87),(12,69,.31),(14,72,.35)],
          3:[(0,76,1.46),(7,74,.32),(9,69,.73),(14,72,.43)],
          4:[(0,65,.86),(6,69,.43),(9.5,76,1.21)],
          5:[(2,71,.59),(5,74,.51),(9,79,.84),(13,76,.41)],
          6:[(0,74,.51),(3,81,.49),(7,77,.94),(11,69,.29),(13,76,.62)],
          7:[(0,79,.83),(5,77,.56),(9,74,.82),(14,69,.31)],
          8:[(.5,76,1.56),(11,64,.29),(13,69,.32)],
          9:[(0,62,.46),(3.5,69,.41),(7,65,.68),(10,57,.41),(12,64,.92)],
          10:[(2,62,.39),(6,57,.54),(11,60,.48),(14,64,.32)],
          11:[(0,65,.52),(3,69,.41),(6,72,.93),(12,74,.58)],
          12:[(0,71,.67),(7,67,.53),(11,62,.35),(14,64,.49)],
          13:[(1,67,.58),(5,74,.37),(8,71,.78),(11,62,.5),(13,69,.61)],
          14:[(0,72,.94),(6,76,.55),(10.5,74,.66),(14,67,.32)],
          15:[(1,69,.58),(4,76,.37),(7,74,.78),(11,64,.5),(13,71,.61)],
          16:[(0,73,1.29),(4,73,.48),(8,73,.34),(12,73,.24)],
          17:[(0,65,.92),(6,60,.52),(13,64,.45)],
          18:[(0,69,.77),(10,65,.89)],
          19:[(0,71,.42),(3,74,.67),(10,69,.84),(14,67,.22)],
          20:[(1,62,.54),(4,67,.52),(9,71,.43),(12,76,.78)],
          # The silent instruction gets a glass pickup and two replies.
          # Split that contour into four registers for the four edits,
          # leaving a breath before the old optical eight opens onto D.
          21:[(1,71,.72),(6,76,.51),(12.5,67,.97)],
          22:[(1,69,.45),(4,74,.42),(9,76,.75),(12,69,.98)],
          23:[(0,74,.62),(2.5,77,.39),(6,81,.74),(11,76,.41),(13,72,.52)],
          24:[(0,67,.77),(3,72,.56),(7,79,.71),(10,76,.43),(14,74,.34)],
          25:[(1,71,.49),(4,74,.97),(10.5,67,.35),(13,76,.43)],
          26:[(0,77,.51),(3,81,.57),(6,74,.72),(10,70,.52),(13,77,.73)],
          27:[(0,76,.87),(5,73,.46),(8,69,.61),(12,73,.49)],
          28:[(0,74,1.22),(6,78,.79),(10.5,81,1.43)],
          29:[(0,83,1.38),(8,81,.58),(11,76,.92)],
          30:[(0,79,.95),(8,74,.8),(13,71,.35)],
          31:[(0,69,.87),(6,71,.38),(12,76,.95)],
          32:[(2,71,.76),(9,67,.28),(11,71,.41),(14,74,.54)],
          33:[(0,77,1.21),(8,74,.36),(12,69,.51)],
          34:[(0,72,.41),(3,79,.48),(6,76,.76),(10.5,67,.4),(13,74,.69)],
          35:[(0,69,1.),(7,74,.75),(12,76,.54)],
          36:[(0,74,.63),(3.5,81,.39),(7,77,.88),(11,69,.28),(13,76,.75)],
          37:[(0,77,1.06),(6,74,.58),(10,81,1.14)],
          38:[(0,79,.74),(4,84,1.23),(11,79,.52),(14,76,.45)],
          39:[(0,77,1.82)],
          40:[(0,60,.26),(3,67,.33),(8,63,.38),(11.5,62,.41)],
          41:[(2,60,.38),(10,66,.59)],
          42:[(0,60,.38),(3,67,.38),(6,72,.49),(9,74,.47),(12,70,.41)],
          43:[(0,75,.59),(4,70,.32),(8,67,.91),(14,72,.3)],
          44:[(0,74,.64),(3,77,.52),(7,72,.5),(10,65,.34),(13,69,.34)],
          45:[(0,67,.56),(5,70,.28),(7,74,.61),(13,77,.44)],
          46:[(0,75,.73),(4,72,.51),(10,68,.46)],
          47:[(0,70,1.14),(6,74,.68),(13,65,.54)],
          48:[(3,67,.53),(9,64,.43),(13,62,.42)],
          49:[(0,65,.56),(7,69,.73),(13,72,.37)],
          50:[(2,74,1.53),(11,71,.85)],
          51:[(2,67,.46),(5,74,.41),(9,71,.83),(14,69,.32)],
          52:[(0,72,.93),(6,76,.6),(10,79,1.14)],
          53:[(1,77,1.07),(8,74,.57),(11,69,.82)],
          54:[(2,69,.87)],
          55:[(4,62,.52),(8,65,.37),(12,69,1.02)],
          56:[(2,76,1.25),(10,74,.49),(14,69,.41)],
          57:[(0,62,.61),(3,69,.36),(7,65,.72),(11,57,.51),(13,64,.54)],
          58:[(0,65,.74),(8,69,.54),(14,72,.45)],
          59:[(1,71,.52),(6,74,.47),(11,79,.66),(15,76,.22)],
          60:[(0,76,.83),(6,74,.58),(10,69,.82)],
          61:[(1,69,.58),(8,74,1.51)],
          62:[(0,78,1.22),(6,76,.46),(9,81,1.51)],
          63:[(0,79,.63),(4,76,1.),(10,74,.49),(13,72,.44)],
          64:[(0,71,.82),(4,74,.51),(7,79,1.39)],
          65:[(4,76,.73),(9,69,.73)],
          66:[(1,71,.53),(4,78,.34),(8,74,.66),(11,66,.56),(13,73,.57)],
          67:[(0,74,.68),(6,71,.5),(10,79,1.07)],
          68:[(0,74,.57),(3,81,.48),(6.5,78,.68),(10,69,.31),(12,76,1.14)],
          69:[(0,76,.73),(6,74,.72),(11,81,.86)],
          70:[(1,79,.88),(5,83,.68),(9,78,.48),(12,76,.83)],
          71:[(0,76,.76),(4,81,.51),(7,83,.63)],
          72:[(0,86,2.49),(11,81,.73)],
          73:[(0,78,1.45),(7,76,.76),(11,69,.86)],
          74:[(0,71,1.29),(6,79,.41),(9,76,.67)],
          75:[(0,74,2.74)]
        }
        assert list(phrase)==list(range(len(KIT)))
        hot={0,6,7,9,11,12,13,14,15,23,24,26,28,29,34,35,36,37,38,39,42,43,44,45,
             57,61,62,66,67,68,69,70,71,72,73}
        for b,notes in phrase.items():
            for i,(step,n,d) in enumerate(notes):
                amplitude=(1. if i==0 else .82)*(.92+.13*cos(i*1.49+b))
                p=.37*sin(1.58*i+b*.2)
                # Mallets take the lead on paper, piano takes over at
                # the desk. Octave doubling lets the motif survive a
                # band-limited phone speaker without sharpening the top.
                if 1<=b<=8 or 40<=b<=46:
                    x=hammer("marimba",n,d*B,.49*cos(.7*b+i))
                    self.note("keys",b,step-.18,x,amplitude*.155,wet=.34)
                if b in (0,3,5,6,8,9,11,13,14,15,17,19,21,22,24,25,27,28,29,30,31,33,35,36,37,38,39,
                         47,49,50,53,55,56,57,58,59,61,62,64,66,67,68,69,70,71,72,73,74,75):
                    x=hammer("piano",n-12 if n>74 else n,(d+.19)*B,-.53*cos(.92*b))
                    self.note("keys",b,step-.051,x,amplitude*.158,wet=.31)
                if b in hot:
                    strength=.149 if b<66 else .17
                    self.note("motif",b,step,ribbon(n,d,i==0),amplitude*strength,.17*p,.271,.164)
                    self.note("spark",b,step+.041,keylight(n+12 if n<=74 else n,d,.8),.047*amplitude,-.69*abs(p),.37,.23)
                else:
                    g=.083 if b in (1,2,8,16,17,18,21,30,41,47,54,56,58,60,65) else .119
                    self.note("spark",b,step,keylight(n,d,1.4),amplitude*g,p,.341,.274)
                    if b in [3,4,5,19,20,22,25,27,32,40,46,50,51,52,53,59,63,64,74,75]:
                        self.note("motif",b,step-.057,ribbon(n-12,d),amplitude*.067,-.24,.262)
        # The mechanical pulse passes from one desk to the other in
        # contrary motion to the main phrase. No single arp is looped.
        for b in [3,4,6,9,10,11,12,13,14,15,16,20,22,23,24,25,26,27,28,30,31,32,33,34,35,36,37,38,
                  40,41,42,43,44,45,46,48,50,52,55,57,58,59,60,62,64,66,67,68,69,70,71,73]:
            grid=[0,2,4,6,8,10,12,14] if b%3 else [0,1,3,4,6,7,9,11.5,14,15]
            for j,u in enumerate(grid):
                if b==71 and u>=11:continue
                i=(b+3*j+j//3)%5+1
                n=HARM[b][i]+(12 if i<4 else 0)
                pan=.83*sin(.6*b+1.783*j)
                x=keylight(n,.144+.105*(j%3),1.18)
                amp=.064 if b>=66 or 41<=b<=45 else .047
                self.note("spark",b,u+.027*(j%2),x,amp*(.59+.34*(j%2)),pan,.116,.12)

    def arcs(self):
        r=self.rack
        for b,step,beats,strength in [(0,0,2.93,.331),(2,8,1.58,.251),(6,0,2.6,.181),
                (9,0,3.13,.271),(13,0,3.8,.204),(16,0,2.45,.203),(18,8,1.47,.158),
                (22,12,1.68,.18),(24,6,1.32,.135),(28,0,3.88,.281),
                (30,8,1.58,.136),(31,12,1.2,.196),(34,6,1.47,.155),
                (35,8,3.06,.253),(37,12,4.,.277),(39,8,1.,.169),
                (42,8,2.,.223),(46,12,2.5,.24),(50,0,3.2,.167),(54,4,2.,.13),
                (55,12,2.8,.22),(57,0,1.9,.204),(61,8,4.83,.24),(63,4,2.1,.228),
                (66,0,4.,.204),(68,0,4.,.217),(72,0,6.2,.45),(74,12,2.6,.155)]:
            root=HARM[b][0]
            self.note("drop",b,step,r.gravity(root,beats*B),strength,.0,.16)
            self.note("drop",b,step+.021,fabric(r,root+22,.864+beats*.196),
                      strength*.37,.61*cos(b),.462)
        for b,step,d,g in [(2,8,1.3,.097),(6,0,2.9,.115),(9,0,3.86,.166),
             (13,0,2,.151),(16,0,1.99,.162),(19,0,2,.069),(22,12,1.3,.068),(24,8,1.42,.076),
             (28,0,3.23,.139),(31,12,1.7,.093),(34,6,2.1,.092),(35,8,2.1,.139),
             (37,12,4.2,.151),(42,8,2.7,.132),(44,8,1.7,.092),
             (46,12,2.5,.109),(50,0,3.55,.139),(55,12,3.82,.142),
             (57,0,1.96,.096),(61,8,2.36,.134),(64,0,1.8,.084),(66,0,2.3,.117),
             (68,0,3.,.104),(71,11,10.8,.142),(74,11,3.05,.063)]:
            self.put("swell",at(b,step)-B*d,air_ride(r,B*d,True),g,wet=.12)
        # Rise by nearly three octaves over the final dolly. Counterrotate
        # the distant partials. Their sidebands begin at consonant fifths.
        sec=at(71,11)-at(66,10)
        t=clock(sec)
        y=np.zeros((len(t),2),dtype=F)
        h=t/sec
        for j,n in enumerate((26,33,38,45,50,57,62,69)):
            f=hz(n)*np.exp2(2.89*h)
            p=phase(f)
            amp=np.exp(-((np.log2(f)-9.91)/1.84)**2)
            amp*=h**.91*ramp(t,sec,sec-.163)
            travel=np.sin(j*1.671+t*(.81+.29*j))*.78
            a=np.sin(p+.3*np.sin(p*2)*h)*amp
            y[:,0]+=a*(1.+travel)**.5
            y[:,1]+=a*(1.-travel)**.5
        self.note("swell",66,10,unit(y),.127,wet=.142)

    def mixdown(self):
        # Shape the clock around the actual transients. The uncompressed
        # percussion and music are printed separately for the edit suite.
        duck=np.ones(LENGTH,dtype=F)
        t=clock(.329)
        for sec,g in self.kicks:
            n=round((sec-.012)*R)
            first=max(0,n)
            last=min(LENGTH,n+len(t))
            shape=1.-g*ramp(t,0,.012)*np.exp(-15*np.maximum(0,t-.051))*ramp(t,.327,.221)
            duck[first:last]=np.minimum(duck[first:last],shape[first-n:last-n])
        parts=bus()
        hits=bus()
        for name,gain,push in [("drums",.788,0.),("metal",.78,.19),("bass",.983,.67),
                   ("sustain",1.,.46),("bows",1.11,.32),("chord",.79,.58),("motif",1.04,.18),
                   ("spark",.97,.22),("swell",1.02,.14),("drop",1.,.396),("keys",.89,.18)]:
            data=self.buses.pop(name)
            v=gain*(1.-push*(1.-duck))
            if name in ("drums","metal"):hits+=data*v[:,None]
            else:parts+=data*v[:,None]
        hits+=self.room("short",.915)*.612
        parts+=self.room("hall",2.786)*.865
        for y in (parts,hits):
            b=clock(LENGTH/R)/D
            # Film cuts with air, including the tiny room in the emulator
            # and 300 ms before the massive view locks on the downbeat.
            for lo,a,z,hi,amt in [
                (.89,1.03,1.99,2.5,.43),(5.67,5.878,5.936,6.,.51),
                (8.05,8.46,8.89,9.,.66),(12.731,12.846,12.945,13.,.67),
                (16.53,16.96,17.3,17.79,.56),(20.23,20.47,20.82,21.14,.41),
                (22.31,22.42,22.61,22.75,.38),(27.62,27.76,27.94,28.,.64),
                (31.44,31.59,31.697,31.75,.48),(35.26,35.33,35.46,35.5,.63),
                (39.17,39.38,39.57,39.79,.61),(41.56,41.71,41.84,42.01,.52),
                (46.47,46.60,46.709,46.752,.53),(54.,54.13,54.22,54.41,.49),
                (60.73,60.94,61.31,61.51,.66),(65.38,65.67,65.92,66.,.8),
                (71.61,71.804,71.997,72.001,.974)]:
                i=max(0,int(lo*D*R)-1)
                j=min(LENGTH,int(hi*D*R)+2)
                y[i:j]*=(1.-amt*window(b[i:j],lo,a,z,hi))[:,None]
            # Thinner as the camera enters playback, wide on re-entry.
            v=window(b,15.86,16.4,16.8,17.01)*.66
            narrow=band(mono(y),275,3900)
            y*=(1.-v)[:,None]
            y+=(v*narrow)[:,None]
            y*=window(b,0,.0008,75.56,75.999)[:,None]
        record("ensemble",band(parts,23,19300))
        record("beats",band(hits,24,19100))


def print_music():
    start=time.monotonic()
    m=Music()
    for fn in (m.kit,m.bottom,m.bowing,m.chord,m.lead,m.arcs,m.mixdown):
        fn()
        print(fn.__name__,round(time.monotonic()-start,2),"s",flush=True)


if __name__=="__main__":print_music()
