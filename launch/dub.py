"""Frame-accurate effects, alternate keyboard performances and masters.

Run after music.score(). The two mixes share picture timing except for
the *contents* of input events. They keep different key contacts in sync
with the actual Harness takes. The room, movements and inner film are
independent of those alternate performances. No spoken guide enters a bus.
"""
from argparse import ArgumentParser
from math import cos, sin, sqrt
import time
import json

import numpy as np
from scipy import signal, ndimage
import soundfile as sf

from continuity import FPS, REEL, EDITOR, NATIVE, BAR, read
from music import Print, LENGTH, METER, R, AUDIO, HARM, save, stereo, mask, times
from resonance import F, band
from soundstage import Materials, traverse
from codec_preview import seat_transients


class Stage(Print):
    """Cue positions here are picture frames. Helpers take a time of
    contact, so a moving part can begin its throw before the mark.
    """
    def __init__(self,seed=19702):
        super().__init__(seed)
        self.rack=Materials(seed)
        self.random=np.random.default_rng(seed+121)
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
        # with English words and the five local Voice -> Send -> Stop cues.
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
                    level=.132*(.63+h*.52)*self.random.uniform(.79,1.155)
                    self.key(at+i,level,pan,key,1.-.062*h)
                    if id=="go":
                        self.key(REEL["connect"]+48+i,level*.61,.43+.12*pan,key,1.14)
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
                    for k,note in enumerate((76,81,85)):
                        x=self.rack.glint(note,.49,.81)
                        self.cue("edge",at+i+5+k*9,traverse(x,-.47,.59),.083-k*.011,wet=0.)
                    self.glide(at+i,at+i+65,.102,(-.81,.79),1.72)
                if "persistent" in event:
                    # One lap along the rim, as distinct from Ultrahand's
                    # three straight passes. Turn at the right-hand button
                    # and finish at the pointer without a second attack.
                    self.glide(at+i,at+i+35,.072,(-.66,.66),1.45)
                    self.light(at+i+32,80,.056,.62,.51,.2,.044,.84)
                    self.glide(at+i+32,at+i+68,.068,(.66,-.66),1.58)

    def invitation(self):
        # Drift over the invitation, select the existing time and call up
        # Harness. The sound of the physical Alt and X keys differs from
        # the narrower, nearer keyboard played inside the next shot.
        self.cue("edge",0,self.rack.bowed(61,1.67,.46),.042,-.43,.35)
        self.glide(8,98,.131,(.65,-.73),.77)
        self.glide(54,115,.061,(.22,-.61),1.25,True)
        self.click(119,.202,-.34,.83)
        self.glide(119,155,.14,(-.46,-.15),1.31,True)
        self.key(155,.147,-.13,4,.79)
        self.glide(173,199,.113,(-.42,.12))
        self.key(201,.169,-.13,2,.79)
        self.key(205,.209,.13,0,1.14)
        self.spring(214,.12,.11,1.061)
        self.light(225,73,.107,.09,.82,.41,.155)
        self.glide(220,248,.135,(.04,-.39),1.4)
        self.land(242,45,.114,mass=.58)
        # One palette in six notes. Bright paint arrives a little later
        # than the source glint. Stagger stereo position with each chip.
        self.land(580,42,.127,.3)
        for i,note in enumerate([66,69,73,76,80,85]):
            self.click(593+5*i,.061,.4-.07*i,.56)
            self.light(645+5*i,note,.071-i*.005,-.24+.163*i,.342,.187,0,.75)
        self.glide(659,727,.173,(.76,-.56),1.1)
        self.click(705,.144,-.35)
        # The pulse train follows the actual measured guide envelope.
        # No guide speech, even underneath the musical performance.
        from arrival import meeting
        _,zh=meeting("zh")
        _,en=meeting("en")
        levels=(zh+en)*.5
        for i,power in enumerate(np.array_split(levels,33)):
            frame=705+i*5.21
            self.key(frame,.041*power.max(),-.27+i*.023,4,.72+power.mean()*.4)
        self.glide(864,936,.153,(.74,-.51),.81)
        self.spring(915,-.26,.152)
        self.cue("edge",923,self.rack.bowed(68,2.08),.047,.42,.4)
        for n in range(933,1059,12):
            self.key(n,.049,.51,0,1.48)
        self.glide(1033,1098,.153,(.52,-.46),.78)
        self.click(1102,.152,-.23,1.58)
        self.glide(1153,1233,.151,(-.73,.58),1.29,True)
        self.light(1218,71,.092,.31)
        self.light(1265,76,.062,.45)
        self.click(1267,.149,.49,.74)
        self.glide(1302,1357,.157,(.51,-.63),.7)

    def colleagues(self):
        # Select a column, stretch the selection, insert a chart and drag
        # it into the presentation. The green selection and blue curve
        # have different friction and spring rates.
        self.spring(1377,-.3,.182)
        self.glide(1381,1462,.147,(-.37,-.21),.79,True)
        for i in range(12):
            self.key(1383+i*6.2,.043,-.21,1,1.18+.025*i)
        self.click(1509,.176,-.11,1.08)
        self.land(1529,45,.168,.05)
        for i in range(12):
            self.key(1527+i*6.54,.067,-.29+.061*i,4,.72+.052*i)
        self.cue("edge",1525,self.rack.bowed(66,1.27),.058,.28,.23)
        self.click(1642,.181,.18)
        self.glide(1653,1781,.211,(-.88,.84),.94,False,.29)
        self.glide(1691,1776,.075,(.74,-.84),1.78,True)
        self.land(1781,42,.21,.39,.84)
        self.click(1782,.162,.39)
        self.light(1784,73,.093,.51)
        self.click(1861,.18,.23,.89)
        self.glide(1860,1979,.196,(-.58,.79),.78)
        self.land(1981,45,.179,.35)
        self.spring(1985,.3,.11)
        self.key(2069,.181,-.24,2,.88)
        self.light(2069,69,.109,-.18,.882)
        self.glide(2098,2169,.146,(.43,-.72),1.42,True)
        self.glide(2158,2238,.234,(-.81,.84),.68,False,.25)
        self.land(2182,35,.201,0.,1.6)
        self.swarm()
        self.spring(2405,.08,.233)
        self.glide(2369,2462,.221,(.52,-.62),.61,False,.17)
        self.cue("moving",2392,self.rack.reverse_air(1.24,.75),.135,.16,.08)

    def swarm(self):
        # The actual staged hands have their own departure distance and
        # contact times. Use those cues to distribute a few close flybys,
        # then let the ensemble of quiet latches run to the far planes.
        from relay import STUDIO
        for z,x,y,angle,kind,ph in STUDIO:
            d=(x*x+y*y)**.5
            if d>5010:continue
            for hand in range(3 if d>650 else 5):
                leave=REEL["team"]+153+9*hand+ph*5+min(41,d*.008)
                arrive=leave+83+d*.006
                p=np.clip(x/5090.,-.92,.92)
                if hand==0 and d<3050:
                    amp=.072-.034*d/3050.
                    self.glide(leave,arrive,amp,(-.2,p),self.random.uniform(.7,1.72))
                self.key(arrive,.035*(1.-.58*d/5010.),p,hand%5,self.random.uniform(.63,1.79))

    def editor(self):
        # A wide optical object becomes sound inside a near-field monitor.
        # The score changes perspective at that instant in music.bounce().
        for at,note,duration,level,pan in [(2469,64,3.07,.092,.42),(2496,57,2.78,.104,-.34),
                (2573,68,2.84,.075,.24),(2629,73,2.72,.053,-.47),(2722,71,1.43,.086,.47)]:
            self.cue("edge",at,self.rack.bowed(note,duration),level,pan,.44,.138)
        self.glide(2494,2621,.207,(.74,-.79),.66,False,.165)
        self.glide(2613,2709,.12,(-.51,.88),1.49)
        self.light(2691,76,.112,-.41,1.26,.54)
        self.glide(2813,2919,.283,(-.63,.52),.69,False,.196)
        self.land(2910,38,.142,-.06,1.54)
        start=REEL["edit"]
        # Blade at 141. Forty-two removed frames get a small ratchet in
        # which tooth spacing is the actual eased travel of the timeline.
        self.cue("touch",start+141-.046*FPS,self.rack.split(),.312,-.52,.126)
        from continuity import ease
        previous=0
        for f in range(143,197):
            here=round(42*ease(f,143,196))
            if here//2!=previous//2:
                self.key(start+f,.089,-.47-here*.005,4,.64+here*.018)
            previous=here
        self.land(start+196,35,.211,-.39,.67)
        self.click(start+197,.185,-.45,1.33)
        self.click(start+210,.214,-.18,.89)
        self.click(start+221,.133,.36,.73)
        self.glide(start+217,start+298,.131,(.11,-.56),.78,True)
        self.spring(start+250,.34,.138)
        self.spring(start+298,-.28,.204)
        self.glide(start+280,start+350,.158,(-.62,.56),.96)
        self.click(start+351,.211,.41)
        self.key(start+384,.11,.46,4)
        self.key(start+394,.193,.49,2)
        self.light(start+395,73,.091,.48,.41,.22)
        self.glide(start+465,start+538,.123,(.24,-.53),.89,True)
        self.click(start+493,.171,-.19,.81)
        for i in range(12):
            self.key(start+497+i*2.77,.048,-.09-.021*i,1,1.344-.05*i)
        self.land(start+532,40,.111,-.34,.64)
        self.spring(start+560,-.04,.214)
        self.glide(start+619,start+710,.134,(-.37,.44),.65)
        self.light(start+689,76,.078,.26,1.13,.58,.24)

    def typed(self,values,start,level=.119,center=0.,drift=.53):
        """Track the character count actually visible on the edit frame.
        Several characters written at once drive a single heavier key.
        """
        last=0
        for f,count in enumerate(values):
            if count>last:
                p=center+drift*(f/len(values)-.5)+self.random.uniform(-.12,.12)
                k=int(self.random.choice([0,1,2,4,4]))
                gap=f-previous if last else 7
                velocity=min(1.,.36+.171*gap)
                previous=f
                self.key(start+f,level*self.random.uniform(.73,1.15)*velocity,
                         p,k,self.random.uniform(.76,1.09))
            last=count

    def checks(self):
        from inspect_site import COMMAND
        from continuity import ramp as smooth
        self.glide(3653,3683,.162,(-.08,.36),.91)
        self.land(3680,42,.152,.04,.83)
        self.typed([round(len(COMMAND)*smooth(t,16,110)) for t in range(111)],3655,.137)
        self.spring(3806,.25,.212,1.27)
        self.glide(3814,3868,.173,(.44,-.35),.82)
        self.click(3919,.13,.13)
        # Exactly 3 by 4 responses on each run. The last failed one
        # descends out of the group. On the second try it resolves.
        for fixed,origin,rate in [(False,3955,1.),(True,5519,3.37)]:
            for i in range(4):
                if not fixed:self.glide(origin+85*i-10,origin+85*i+23,.129,(-.22,.31),1.18)
                for j in range(3):
                    frame=origin+(i*85+25+j*20)/rate
                    pan=(j-1)*.53
                    failed=not fixed and (i,j)==(3,2)
                    if failed:
                        self.click(frame,.192,pan,1.24)
                        self.light(frame,66,.153,pan,.36,.17,0)
                        self.light(frame+8,62,.122,pan,.532,.23,0)
                    else:
                        self.click(frame,.104 if fixed else .132,pan,.73)
                        self.light(frame,((71,74,78),(68,71,76),(69,73,76),(73,76,81))[i][j],
                                   .063 if fixed else .071,pan,.17 if fixed else .33,.192,0)
        self.land(4311,37,.148,.37)
        self.click(4368,.216,.14,.87)
        self.glide(4387,4465,.147,(.13,.71),.62,True)
        self.click(4470,.157,-.43,1.04)
        self.light(4471,68,.075,-.34,.776)
        self.key(4484,.134,-.32,2,.84)
        self.glide(4591,4638,.141,(.73,-.48),1.29)
        self.glide(4834,4861,.151,(-.49,.52),.83)
        self.click(4895,.164,-.17)
        self.click(4934,.185,.23)
        self.light(4935,68,.079,.29)
        self.glide(4964,4997,.113,(.41,-.49),1.11)
        self.glide(5171,5212,.164,(.75,-.57),.82)
        self.click(5222,.174,-.39)
        self.glide(5222,5248,.111,(-.51,-.19),1.23,True)
        self.key(5296,.214,-.31,2)
        self.spring(5297,.4,.186,.73)
        self.light(5296,80,.115,.48,.497,.35)
        self.glide(5360,5395,.153,(-.33,.17),.83)
        self.spring(5483,.09,.232,1.26)
        self.glide(5490,5538,.162,(.57,-.15),1.65)
        self.land(5625,33,.224,mass=1.17)
        for n,k,p in [(5626,76,-.43),(5633,81,.47),(5641,85,.23)]:
            self.light(n,k,.086,p,1.159,.5,.123)
        # Four delivered pieces arrive on the desk, then the live stage.
        self.glide(5775,5855,.138,(.74,-.68),.82)
        self.glide(5910,6038,.176,(.68,-.74),1.01)
        for i in range(4):
            self.glide(6050+9*i,6164+7*i,.11,(.09,.58*(-1)**(i+1)),.791+.224*i)
            self.spring(6169+7*i,.45*(-1)**(i+1),.117,1.22-.15*i)
        self.glide(6207,6289,.179,(-.45,.43),.63)
        self.land(6414,33,.189,mass=1.94)
        for n,k,p in [(6410,57,-.71),(6414,64,.67),(6422,73,.37)]:
            self.cue("edge",n,self.rack.bowed(k,1.51),.096,p,.49)
        for i in range(9):
            self.click(6414+i*2.35,.113-.008*i,(-1)**i*(.87-.078*i),1.1-i*.053)
        self.glide(6472,6510,.112,(.64,.05),1.27)

    def development(self):
        from build import WRITING,write_count,LINES,proof
        from continuity import ramp as smooth
        # The pointer at full magnification and the same contact sampled
        # from the Rust painter share a soft, slightly inharmonic interval.
        self.cue("edge",6639,self.rack.bowed(61,3.65),.105,-.31,.35,.14)
        self.cue("edge",6649,self.rack.bowed(68,2.43),.097,.57,.42)
        self.glide(6655,6841,.168,(.637,-.875),.48,False,.217)
        self.light(6803,76,.114,-.16,1.52,.51,.155)
        self.spring(6863,.14,.15,.762)
        self.glide(6866,6940,.126,(.67,-.48),1.6,True)
        self.click(6940,.186,-.23)
        self.key(6982,.148,.31,2)
        for num,(first,end) in WRITING.items():
            indent=len(LINES[num-1])-len(LINES[num-1].lstrip())
            values=[write_count(t,num)-indent for t in range(first,end+1)]
            self.typed(values,REEL["coding"]+first,.126,center=-.14,drift=.37)
            self.key(REEL["coding"]+end+2,.143,.18,2,.785)
        self.glide(7176,7217,.127,(-.12,.44),1.19)
        for i,(n,p) in enumerate([(7216,-.54),(7239,.54)]):
            self.click(n,.187,p,.724)
            self.light(n,73+3*i,.107,p,.733,.41,.16)
        self.spring(7268,0.,.159)
        self.glide(7354,7391,.129,(.48,-.35),.88)
        self.typed([round(len(proof()["command"])*smooth(i,2,43)) for i in range(44)],
                   REEL["coding"]+511,.104,-.03,.38)
        self.key(7419,.219,.13,2,.73)
        self.key(7431,.151,-.29,4)
        self.click(7443,.159,-.24)
        self.light(7445,76,.136,.32,.958,.42,.185)
        self.light(7451,80,.089,.21,.938,.42,.185)
        self.cue("edge",7534,self.rack.bowed(69,2.93,.56),.104,.41,.46)
        self.cue("edge",7561,self.rack.bowed(64,3.24,.65),.079,-.58,.42)
        self.glide(7557,7650,.142,(-.59,.83),.69,False,.215)
        self.glide(7751,7796,.154,(-.15,-.61),.84)
        self.land(7790,38,.149,-.51)
        self.glide(7803,7842,.172,(-.12,.57),1.18)
        self.land(7837,45,.112,.52)
        # The second, reduced editor is the same "go" take. The second
        # performance in the localized bus owns its small keystrokes.
        self.glide(7962,8028,.136,(-.62,.47),.81)
        # Three arcs with increasingly long rotating glass ribs. The
        # brighter contact moves left to right around the final ring.
        for j,(at,base,steps) in enumerate([(8010,59,12),(8134,64,11),(8275,62,15)]):
            self.cue("edge",at,self.rack.bowed(base,1.83,.84),.096,.33,.46)
            for i in range(steps):
                pan=.28+.52*sin(i*.53+.42*j)
                self.click(at+i*7.4,.042+.031*(i%3==0),pan,.87+.146*cos(i*.62))
                if i%4==0:
                    self.light(at+i*7.4,base+12+((i//4)*7)%12,.042,pan,.39,.22,.15)
            self.glide(at+84,at+137,.103,(.53,-.49),.61+.23*j)
        self.spring(8375,.39,.171)
        self.glide(8409,8464,.153,(.64,-.48),1.04)
        self.land(8438,35,.134,mass=.87)
        self.glide(8555,8672,.115,(-.48,.28),.77,True)
        self.glide(8652,8741,.095,(.11,-.56),.91)
        # There is deliberately no click on either draft button.

    def release(self):
        # Individual displays give way to a continuous spatial motion. The
        # pulse spacing follows the change in log field of view. Keep the
        # last quarter second free of foreground effects before the hit.
        start=REEL["wall"]
        for i,(lo,hi) in enumerate([(53,119),(79,168),(155,234),(199,296),(269,376),
                            (335,445),(389,493),(438,525),(470,547),(510,601),(538,647)]):
            s=(-1)**i
            self.glide(start+lo,start+hi,.157+.009*i,(-s*.82,s*.84),
                       .71+.369*sin(i*.845+.5),False,.207)
        for i in range(143):
            f=round(48+574*sqrt((i+.36)/143))
            side=self.random.uniform(-.88,.88)
            mass=self.random.uniform(.51,1.21)
            level=(.115-.067*i/143)*self.random.uniform(.47,1.21)
            if i%7==0:
                chord=HARM[min(int((start+f)/FPS/BAR),87)]
                self.light(start+f,chord[1+i%5]+12,level*.58,side,.268,.18,0)
            else:self.click(start+f,level,side,mass)
        for i in range(2):
            self.cue("moving",start+398-i*131,self.rack.reverse_air(4.127+2.18*i,.66+.59*i),
                     .131+.031*i,(-1)**i*.47,.134)
        self.cue("edge",start+313,self.rack.bowed(61,4.92),.061,-.48,.48)
        self.cue("edge",start+448,self.rack.bowed(69,3.21),.07,.36,.48)
        self.land(9450,33,.286,mass=1.78)
        self.cue("touch",9451,self.rack.split(.693),.194,.134,.337)
        # The freeze in scale, the fusion from tip to stem and the rise of
        # the brand each get a single clear acoustic event of their own.
        self.cue("edge",9453,self.rack.bowed(76,2.16,.53),.106,.47,.52,.19)
        self.glide(9499,9625,.19,(-.79,.74),.77,False,.207)
        for i,note in enumerate((73,76,81,85)):
            self.light(9512+19*i,note,.099-i*.016,-.39+.26*i,1.13,.54,.169)
        self.cue("edge",9549,self.rack.bowed(64,2.24,.42),.093,-.58,.63)
        self.glide(9630,9760,.12,(.39,-.27),.57,False,.33)
        self.land(9761,45,.094,0.,.79)
        self.light(9765,76,.068,-.15,1.95,.42,.045)
        self.light(9788,81,.046,.21,1.73,.49,.018)

    def dub(self,local=False):
        # Keep the space connected to the objects. Only sub-bass is
        # centre-only. The reflections are always high-passed.
        track=stereo()
        for name,gain in [("touch",1.18),("keys",1.12),("edge",1.08),("moving",1.17)]:
            if name not in self.buses:continue
            layer=self.buses.pop(name)
            track+=layer*gain
        track+=self.room(1.22 if local else 1.878)*.81
        return band(track,36,17900)

    def cues(self,name):
        data=dict(frames_per_second=FPS,columns=["frame","bus","samples","gain"],
                  events=sorted(self.notes))
        (AUDIO/(name+".json")).write_text(json.dumps(data,indent=1),encoding="utf-8")

def print_effects():
    stage=Stage()
    for cue in [stage.invitation, stage.colleagues, stage.editor, stage.checks,
                stage.development, stage.release]:
        cue()
        print(cue.__name__,len(stage.notes),"events so far",flush=True)
    save("effects",stage.dub())
    stage.cues("effects")


def print_keys(lang):
    stage=Stage(2138 if lang=="zh" else 2929)
    stage.keyboard(lang)
    save("key-"+lang,stage.dub(True))
    stage.cues("key-"+lang)


def stem(name):
    audio,rate=sf.read(AUDIO/(name+".wav"),dtype="float32")
    assert audio.shape==(LENGTH,2) and rate==R
    return audio


def linked_peak(data,ratio=4):
    """Oversample in overlapping chunks. Retain the maximum between
    original frames, linked across channels, in the time base of the film.
    This avoids four copies of a feature-length stereo track in memory.
    """
    peaks=np.empty(len(data),dtype=F)
    for start in range(0,len(data),3*R):
        end=min(len(data),start+3*R)
        lo=max(0,start-256)
        x=data[lo:end+256]
        dense=signal.resample_poly(x,ratio,1,axis=0,window=("kaiser",9.))
        local=dense[(start-lo)*ratio:(end-lo)*ratio]
        peaks[start:end]=np.abs(local.reshape(-1,ratio*2)).max(axis=1)
    return peaks


def trim(master,target=-14.15,ceiling=-1.68):
    """Two iterations of integrated loudness with a stereo peak constraint.
    A flat window covers every intersample peak before and briefly after
    the attack. The smoothing kernel fits inside that window. The final
    AAC files receive a second independent true-peak check in FFmpeg.
    """
    base=METER.integrated_loudness(master)
    gain=10.**((target-base)/20)
    peaks=linked_peak(master)
    # Work in gain reduction. Apply a continuous knee in the last 1.2 dB
    # so the front of the largest kick retains its natural crest.
    bound=10.**(ceiling/20)
    for i in range(2):
        p=peaks*gain/bound
        over=np.maximum(0.,p-.875)
        shoulder=np.where(p<1.125,1.+2.*over*over,p)
        compression=1.-1./shoulder
        close=ndimage.maximum_filter1d(compression,1451,origin=336)
        # Follow the release with a second, slower stage. Filter the
        # control voltage only. Do not filter or clip the actual mix.
        hold=ndimage.uniform_filter1d(close,615,mode="nearest")
        trail=signal.lfilter([.00061],[1.,-.99939],hold).astype(F)
        reduction=np.maximum(hold,trail)
        out=(master*(gain*(1.-reduction))[:,None]).astype(F)
        actual=METER.integrated_loudness(out)
        gain*=10**((target-actual)/20)
    print("LUFS",round(actual,3),"dBTP",round(float(20*np.log10(linked_peak(out).max())),3),
          "fraction limited",round(float((reduction>.01).mean()),4),
          "max GR",round(float(-20*np.log10(1.-reduction.max())),3),flush=True)
    return out


def mix(lang):
    music=stem("ensemble")
    keys=stem("key-"+lang)
    fx=stem("effects")
    # Keep the centre hit solid on mono speakers. A little independent
    # high-mid room comes up as the desktop becomes the wall of screens.
    t=times()
    direct=fx+keys
    peak=np.abs(band(direct,236,6400)).max(axis=1)
    fast=ndimage.maximum_filter1d(peak,2713,origin=830)
    envelope=ndimage.uniform_filter1d(fast,833)
    space=np.clip(.243*(envelope-.037),0.,.123)
    music*=(1.-space)[:,None]
    # Move briefly outside of the virtual monitor. Allow the blade and
    # transport noises to be closer to the viewer than the speaker.
    emphasis=mask(t,46.83,48.25,53.74,55.17)
    fx*=1.-.076*emphasis[:,None]
    # Preserve the deliberately short negative space in the formation of
    # monitors. The main musical impact still lands on the exact downbeat.
    breath=mask(t,156.74,157.11,157.485,157.501)
    fx*=(1.-.82*breath)[:,None]
    raw=music+fx+keys
    side=band((raw[:,0]-raw[:,1])*.5,157,15000)
    field=.087+.182*mask(t,145.8,149.2,157.18,160.41)
    raw[:,0]+=field*side
    raw[:,1]-=field*side
    raw=band(raw,21,20400)
    raw*=mask(t,0,.004,164.31,164.999)[:,None]
    save("master-"+lang,seat_transients(trim(raw),linked_peak))


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("part",choices=["all","effects","keys","mix","music"],default="all",nargs="?")
    args=p.parse_args()
    start=time.monotonic()
    if args.part=="music":
        from music import score
        score()
    if args.part in ("effects","all"):print_effects()
    for lang in ("zh","en"):
        if args.part in ("keys","all"):print_keys(lang)
        if args.part in ("mix","all"):mix(lang)
    print("Studio",round(time.monotonic()-start,2),"s",flush=True)
