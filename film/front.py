"""The concept assembly from the brief to the public release.

Use the actual before/after audit captures rather than drawing twelve
green ticks from a timer. Everything that looks like a desktop outside
those pages is a motion-design scene, with no send or publish actions.
"""
import math

import numpy as np
from PIL import Image

import desks
from geometry import ease, ramp
from materials import (INK, BLUE, MINT, RED, GOLD, PINK, PURPLE, PALETTE,
                       sail, invite, briefing, launch_item, editor, waveform, strip)
from reels import CREW, EDIT, AUDIT, DEVELOP, RELEASE, WALL, BAR, BEAT, rehearsal
from studio import Studio, mix, move


class Front(Studio):
    def __init__(self, stage):
        super().__init__(stage)
        self.register("poster", sail())
        self.take, self.proof = rehearsal()
        self.prepared = set()
        self.randomness = np.random.default_rng(1935).random((192, 8))

    def prepare(self, n):
        if n in self.prepared:
            return
        if n == 0:
            self.register("invite", invite())
            self.register("request", briefing())
        if n == 1:
            for j in range(3):
                for state in (0, 1):
                    self.register(("doc", j, state), launch_item(j, state))
            for j in range(desks.NUM):
                reel = np.load(desks.path(j), mmap_mode="r")
                self.register(("support",j), reel[11+j%45])
        if n == 2:
            self.register("nle", editor())
            self.register("wave", waveform())
            self.register("strip", strip())
        if n == 3:
            for tag in ("before","after"):
                for path in (self.take / tag).glob("*.png"):
                    with Image.open(path) as page:
                        self.register((tag,path.stem), page.copy())
        self.prepared.add(n)

    def draw(self, t):
        scenes = ((CREW, 0, self.ask), (EDIT, CREW, self.crew), (AUDIT, EDIT, self.cut),
                  (DEVELOP, AUDIT, self.inspect), (RELEASE, DEVELOP, self.code),
                  (WALL, RELEASE, self.publish))
        for i,(end, start, draw) in enumerate(scenes):
            if t < end:
                self.prepare(i)
                draw(t-start)
                self.finish()
                return
        raise ValueError(t)

    def ask(self, t):
        self.setup(t, .98)
        # Catch the old time before the user opens the floating editor.
        enter = ease(t,.85,1.68)
        leave = ease(t,6.62,7.52)
        x = mix(718,960,enter)
        y = mix(540,612,enter)
        self.camera(x,y,1.32-.25*enter+.055*math.cos(t*.80)-.35*leave,
                    -.12+.13*enter,.05*(1-enter),-.032*(1-enter)+.045*leave)
        self.sprite("invite",960,540-310*enter-360*leave,1540,
                    radius=31,shadow=76,shine=.12,alpha=1.-leave)
        if t < 1.32:
            self.rect(516,771,460,7,RED,radius=4,wipe=ease(t,.33,.83),
                      alpha=1.-ease(t,.88,1.15))
        # Fold the sheet behind a darker scrim and let the brief stay
        # sharp while the user's focus is on its last sentence.
        self.rect(960,540,4000,2700,"#062338",alpha=.51*enter*(1.-leave))
        if t>.84:
            v = 710+450*(1-enter)-150*leave
            self.sprite("request",960,v,1320,shadow=60,radius=44,alpha=enter*(1.-leave))
            self.cursor(345,v-173,1.52,alpha=enter*(1.-leave))
            for j,(line,start,end) in enumerate((
                    ("周五发布会改到晚上八点。",1.37,2.25),
                    ("更新演示稿、邀请函和报名页，把开场片也剪好。",2.09,3.59),
                    ("发之前给我看。",3.50,4.18))):
                self.type(line,352,v-55+j*68,45,INK if j!=2 else "#0c66bc",
                          540,"l",wipe=ramp(t,start,end),alpha=1.-leave)
        # The arrow exits the send button towards the next camera.
        cx, cy = move(t,[(0,272,768),(.28,295,759),(.85,745,767),(1.68,621,861),
                         (3.9,637,849),(5.30,1360,777),(6.,1544,854),
                         (6.56,1544,854),(7.48,957,498)])
        self.cursor(cx,cy,2.85+3*leave,hit=t-6.09,alpha=1.-ease(t,7.39,7.5))
        self.fan(t-6.59, .95, cx,cy, 56, fade=1.-ease(t,7.32,7.5))

    def fan(self, t, duration, x,y, count, fade=1.):
        """Independent paths open into a wide, moving spiral. No cursor
        here is meant to represent an additional physical input device."""
        if t<=0 or fade<=.001:
            return
        for i,(a,b,c,d,e,f,g,h) in enumerate(self.randomness[:count]):
            u=(t-duration*.36*c)/(duration*(.54+.36*g))
            if u<=0 or u>1:
                continue
            life=ramp(u,0,.09)*(1.-ease(u,.72,1.))*fade
            angle=math.tau*(a+u*.085+.027*math.sin(u*3.3+7.*d))
            radius=u**1.57*(760+1720*b)
            target=(x+radius*math.cos(angle),y+.71*radius*math.sin(angle))
            k=(1.3+2.5*f)*(.53+u*.72)
            self.cursor(*target,k,PALETTE[i%8],alpha=life,
                        roll=.17*math.sin(a*6+u*1.7),depth=(e-.5)*180)

    def crew(self,t):
        self.setup(CREW+t,1.-.92*ease(t,4.67,6.93))
        # Read each desk in turn. On the downbeat their planes recede,
        # opening a second ring of supporting work around the three.
        frames=[(0.,-15,512,1.34,-.15),(.75,7,530,1.62,-.10),
                (1.23,23,543,1.56,-.063),(1.97,943,526,1.60,.085),
                (2.54,982,555,1.60,.11),(3.38,1894,527,1.54,.13),
                (3.96,1890,554,1.50,.07),(5.16,960,535,.59,-.096),
                (5.97,960,540,.47,-.11),(6.64,960,540,.40,-.046),(7.5,960,540,1.,0.)]
        ax,ay,zoom,angle=move(t,frames)
        self.camera(ax,ay,zoom,angle,-.064*math.cos(.98*t),angle*.23)
        away=ease(t,6.28,7.35)
        if t>3.86:
            for n in range(35):
                row=n//7-2
                col=n%7-3
                if row==0 and abs(col)<2 or abs(row)==2 and abs(col)==3:
                    continue
                ready=ease(t,3.94+.08*(abs(row)+abs(col)),5.30+.06*abs(col))
                k=.66+.34*ready
                bx=960+col*(906+26*math.sin(t*.96+n))
                by=540+row*662+(1.-ready)*row*180
                self.sprite(("support",(n*13+2)%48),bx,by,844*k,596*k,
                            shadow=56,radius=34,alpha=ready*(1-away),
                            depth=158-83*math.sin(n*3.43+t),shine=.30)
                self.cursor(bx+204*math.sin(n+3*t),by+145*math.cos(t*1.7+1.36*n),
                            3.6,PALETTE[n%8],alpha=ready*(1-away),depth=158-83*math.sin(n*3.43+t))
        for n, start in enumerate((.70,2.11,3.51)):
            x = 960+(n-1)*920
            y = 540+23*math.sin(t+n)
            v=t-start
            updated=int(v>=.07)
            self.sprite(("doc",n,updated),x,y,840,600,
                        radius=24,shadow=52,shine=.14,alpha=1.-away)
            target=x+(-103,-244,-260)[n]
            col=(BLUE,"#fa623a","#10c893")[n]
            # Selection precedes the change. Each point pauses, checks
            # the new time, then travels to the control for that document.
            if -.29<v<.25:
                self.rect(target,y+118,(247,233,165)[n],(101,101,70)[n],col,
                          radius=8,alpha=.24*ramp(v,-.28,-.08)*(1-ramp(v,.05,.22)))
            px,py=move(v,[(-.65,x+210,y+25),(-.08,target+44,y+134),
                          (.18,target+44,y+134),(.64,x+293,y+226),
                          (1.91,x+280,y+211),(3.2,x+122,y+67)])
            self.cursor(px,py,2.45+1.66*ramp(t,4,5.5),col,alpha=1.-away,hit=v)
        self.fan(t-4.8,2.42,960,540,168,fade=1.-away)
        # The finished illustration comes forward as the source file.
        # Camera reset is exact at the cut to the next program monitor.
        self.camera()
        s=ease(t,6.39,7.5)
        if s>0.:
            self.sprite("poster",960-80*(1.-s),540+96*(1.-s),1920*(.04+.96*s),
                        radius=26*(1-s),shadow=65*(1-s),roll=-.123*(1-s),
                        alpha=ramp(s,0,.12))

    def cut(self,t):
        self.setup(EDIT+t)
        z=1920/896
        # The frame begins exactly on the source rectangle, so the
        # interface appears by moving the lens, without a dissolve.
        u=ease(t,1.16,3.13)
        lean=math.sin(math.pi*u)
        x,y,k,yaw=move(t,[(0,962,340,z,0.),(1.16,962,340,z,0.),
                          (3.13,947,539,.947,-.044),(3.74,932,550,1.00,-.060),
                          (4.64,808,781,1.77,-.16),(5.23,756,801,1.76,-.085),
                          (6.22,931,539,1.01,.072),(7.5,954,520,.968,0.)])
        self.camera(x,y,k,yaw+.09*lean,-.064*lean-.042*math.sin(t)*u,
                    -.056*lean-.024*math.sin(t*1.23)*u)
        self.sprite("nle",960,540,1920,radius=16,shadow=64)
        self.sprite("poster",962,340,896)
        # Title is added inside the program monitor only after the
        # original artwork has occupied the frame for a brief moment.
        text_in=ease(t,1.93,2.68)
        fixed=t>=3.55
        timecode="20:00" if fixed else "19:00"
        self.rect(716,461,338,189,"#0a252c",radius=18,alpha=.9*text_in)
        self.type("周五发布会",571,416,38,"#f9fffc",625,"l",alpha=text_in)
        self.type(timecode,567,497,81,"#ffffff",610,"l",track=-3,alpha=text_in)
        self.type("开场",837,511,25,"#d9f9f4",420,alpha=text_in)
        self.rect(956,740,1440,58,"#533772",radius=8)
        self.type("T    周五发布会    /    "+timecode,265,739,26,"#ebd8ff",560,"l")
        trim=180*(1.-ease(t,4.16,4.73))
        self.rect(326,833,179,94,"#515969",radius=6,alpha=min(1.,trim/42))
        self.sprite("strip",956+trim,833,1440,radius=6)
        self.rect(237+trim,833,5,95,"#cfe2ff")
        self.sprite("wave",936+174*(1.-ease(t,4.79,5.25)),928,1400,radius=7)
        for n in range(5):
            self.rect(308+n*277,1017,141+66*math.sin(n),51,"#844361",radius=7)
        head=236+160*(min(6.,.8+t*.77)-4.6*ease(t,5.26,5.8)+.46*max(0.,t-5.8))
        self.rect(head,868,3,375,"#ff6d55")
        self.rect(head,694,16,16,"#ff6d55",roll=.785)
        for points,col,hit in [
            ([(1.64,1440,238),(2.46,1161,396),(3.32,558,742),
              (3.69,558,742),(4.95,1158,758),(6.67,1090,413)],PURPLE,3.52),
            ([(2.06,198,217),(3.7,412,832),(4.15,412,832),
              (4.73,237,832),(5.12,237,832),(6.42,995,621)],BLUE,4.15),
            ([(2.08,337,485),(4.44,728,926),(4.8,728,926),
              (5.25,554,926),(5.48,554,926),(6.5,584,914)],MINT,4.8),
            ([(1.83,1688,198),(2.93,1761,301),(3.4,1803,301),
              (5.18,1784,483),(6.91,1819,34)],GOLD,3.2)]:
            px,py=move(t,points)
            self.cursor(px,py,2.34,col,alpha=ramp(t,2.,2.54),hit=t-hit)

    def inspect(self,t):
        from development import inspect
        inspect(self,t)

    def code(self,t):
        from development import code
        code(self,t)

    def publish(self,t):
        self.setup(RELEASE+t)
        s=ease(t,.53,3.58)
        self.camera(912+48*s,264+276*s,mix(1.61,1/.993,s),
                    -.118*(1-s),-.053*(1-s),.021*(1-s))
        self.sprite("github",960,540,1920)
        self.cursor(1242+177*t,190+84*t,2.6,alpha=1.-ramp(t,1.,1.87))
