"""Proof, delivery and the second meaning of the launch.

Timing is in local shot seconds. The audit consumes the lead's real
observations. Every source line below comes from the pinned revision in
docs/rehearsal.md. We dramatize *writing* those lines. We do not claim
that recording the film made or released a change in the main checkout.
"""
import math
import re

from geometry import ease, ramp
from materials import INK, MINT, RED, GOLD
from reels import AUDIT, DEVELOP, BEAT
from studio import mix

MUTED = "#a3b4c9"
LIGHT = "#e7effc"
GOOD = "#5aefba"
WARN = "#ff8862"
ROUTES = (("agenda","活动日程"),("confirmation","预约确认"),("signup","直播报名"))
SIZES = (1920, 1366, 820, 390)
# Tick clocks are also consumed by the sequencer in sound.py.
CHECKS = [6*BEAT + j*BEAT*.5 for j in range(12)]
REPLAY = [22*BEAT + j*BEAT/6 for j in range(12)]
FIX = 19*BEAT


def inspect(s,t):
    before, after = s.proof["before"], s.proof["after"]
    err = before["issues"][0]
    wrong = (err["route"],err["width"])
    s.setup(AUDIT+t)
    arrive = ease(t,1.65,2.43)
    examine = ease(t,6.13,6.91)*(1.-ease(t,9.52,10.29))
    deliver = ease(t,12.6,13.31)
    fix = ramp(t,FIX,FIX+.11)
    repeat = t>=REPLAY[0]
    # The command is the title, then becomes the small header over the
    # measured viewport matrix. The shells on the two passes are identical.
    y = mix(583,92,arrive)
    z = 1.-.38*arrive
    x = mix(258,118,arrive)
    visible=(1.-ramp(examine,.04,.50))*(1.-ramp(deliver,.0,.52))
    s.rect(960,579,1655,179,"#080e17",radius=42,shadow=55,alpha=1.-arrive)
    s.type("三个页面，四种屏宽。",960,355-82*arrive,76,LIGHT,600,
           alpha=ramp(t,.04,.39)*(1-ramp(t,1.50,1.89)),track=-2)
    s.type("本地脚本，无需模型",960,765,38,MUTED,490,
           alpha=ramp(t,.25,.64)*(1-ramp(t,1.55,1.98)))
    s.type(">",x-38*z,y,57,GOOD,610,"r","code",scale=z,alpha=visible)
    command="cyberhand run --file check-launch.js"
    tw=s.type(command,x,y,65,LIGHT,560,"l","code",scale=z,
              wipe=ramp(t,.13,1.36),alpha=visible)
    if t<1.72:
        s.rect(x+tw*ramp(t,.13,1.36)+10,y,4,59,GOOD,alpha=1.-ramp(t,1.35,1.7))
    if not arrive:
        return
    # Twelve visual results are derived from the first and second JSON
    # receipts. Keep the desktop page visible beside its mobile variant.
    ok = t>=REPLAY[-1]
    failed = CHECKS[-1]<=t<FIX
    summary = after if ok else before
    total=summary["checked"]
    # Remove the previous pass's total before replaying from zero.
    tally=sum(time<=t for time in (REPLAY if t>=FIX else CHECKS))
    status=(str(summary["passed"]) if ok or failed else str(tally))+" / "+str(total)
    stamp=GOOD if ok else (WARN if failed else LIGHT)
    header=ramp(arrive,.76,1.)*visible
    s.type(status,1838,88,56,stamp,620,"r",alpha=header,track=-1.6)
    s.type("已通过" if ok or failed else "已检查",1607,90,28,MUTED,520,"r",alpha=header)
    s.rect(960,159,1760,2,"#48576a",alpha=.68*header)
    for col,w in enumerate(SIZES):
        x=501+col*383
        s.type(str(w)+" px",x,205,28,MUTED,550,alpha=header)
    for row,(route,name) in enumerate(ROUTES):
        y=351+row*249
        s.type(name,105,y,36,LIGHT,520,"l",alpha=header)
        for col,width in enumerate(SIZES):
            idx=row*4+col
            stamped=(REPLAY if repeat else CHECKS)[idx]
            selected=(route,width)==wrong
            opening=ease(t,2.16+idx*.018,2.58+idx*.018)
            a=opening*visible
            if a<=.001:
                continue
            ready=ramp(t,stamped-.033,stamped+.049)
            scale=.79+.21*opening+.047*math.exp(-((t-stamped)/.107)**2)
            x=501+col*383
            py=y+64*(1.-opening)
            state=next((entry for entry in (after if t>FIX else before)["issues"] if
                        (entry["route"],entry["width"])==(route,width)),None)
            shade=WARN if state and not repeat else GOOD
            w,h=353*scale,219*scale
            s.rect(x,py,w,h,"#192534",radius=17,shadow=19,alpha=a)
            if ready and not (selected and t>FIX and not repeat):
                s.rect(x,py,w,h,shade,radius=17,alpha=ready*a*.95)
                s.rect(x,py,w-6,h-6,"#142233",radius=15,alpha=a)
            tag="after" if t>FIX or repeat else "before"
            key=(tag,route+"-"+str(width))
            ratio=s.frames[key].width/s.frames[key].height
            pw,ph= (321*scale,321*scale/ratio) if ratio>1 else (177*scale*ratio,177*scale)
            s.sprite(key,x,py,pw,ph,radius=6,alpha=a)
            if ready and not (selected and t>FIX and not repeat):
                px=x+w*.5-28
                s.rect(px,py-h*.5+28,44,44,shade,radius=22,alpha=a*ready)
                if selected and not repeat:
                    s.type("!",px,py-h*.5+28,30,"#2a100a",780,alpha=a*ready)
                else:
                    # Draw the check ourselves to avoid a symbol-font
                    # dependency and match the physical click-ring weight.
                    s.rect(px-6,py-h*.5+31,13,4.8,"#09261d",roll=.78,radius=2,alpha=a*ready)
                    s.rect(px+4,py-h*.5+27,23,4.8,"#09261d",roll=-.86,radius=2,alpha=a*ready)
    if examine>0.:
        # Blow up the one failing capture, at almost its native size.
        # Digit replacement is the hard cut between two real PNGs.
        px=mix(1650,1443,examine)
        py=mix(849,540,examine)
        zoom=.21+.85*examine
        col=mix(280,185,examine)
        a=ramp(examine,.43,.96)
        s.rect(px,py,424*zoom,880*zoom,"#323f53",radius=47*zoom,shadow=70,alpha=a)
        tag="before" if t<FIX else "after"
        s.sprite((tag,"signup-390"),px,py,390*zoom,844*zoom,radius=34*zoom,alpha=a)
        s.type("报名页    /    390 px",col,223,36,MUTED,500,"l",alpha=a)
        s.type("手机底栏漏了一处",col,366,83,LIGHT,610,"l",alpha=a*(1-fix),track=-2)
        s.type("底栏已更新",col,366,83,LIGHT,610,"l",alpha=a*fix,track=-2)
        stamp=err["found"][0] if t<FIX else err["expected"]
        s.type(stamp,col-6,570,226,WARN if t<FIX else GOOD,620,"l",track=-11,alpha=a)
        say=ramp(t,7.26,7.58)
        s.rect(col+423,837-27*say,856,128,"#e3ebf9",radius=36,alpha=a*say)
        s.type("只改手机底栏，再查一次。",col+45,837-27*say,49,INK,540,"l",alpha=a*say)
        s.cursor(px+68,py+389*zoom,3.,alpha=a,hit=t-FIX)
    if deliver:
        v=ramp(deliver,.51,1.)
        confirm=ease(t,14.51,14.97)
        s.type("开场时间已核对",960,213,60,LIGHT,600,alpha=v)
        s.type("20:00",945,433,241,GOOD,650,track=-13,alpha=v)
        s.type("演示稿     邀请函     报名页     开场片",960,634,43,LIGHT,460,alpha=v)
        # A human reply closes the condition set in the original brief.
        # Keep the agent's glass cursor away from the approval control.
        s.rect(960,836,647,126,"#e8f5ff",radius=49,alpha=v)
        s.type("等你确认后发布",960,836,44,INK,550,alpha=v*(1-ramp(confirm,0,.42)))
        s.type("你",724,836,34,"#0b66ad",660,alpha=ramp(confirm,.40,.60))
        s.type("确认，可以发布。",804,836,44,INK,550,"l",wipe=ramp(confirm,.41,1.))


def syntax(s, text, x, y, size, progress, alpha):
    """Colour a short real Rust excerpt token by token, preserving the
    monospaced alignment while a mask reveals each word from the left.
    """
    unit=size*.55
    start=x
    for token in re.findall(r"\s+|\w+|[^\w\s]",text):
        is_type=token in {"CYAN","LILAC","PEARL","Shape"}
        if is_type:
            tint="#73eceb"
        elif token.isnumeric():
            tint="#ffb083"
        elif token in {"let","fn","for","in","mut"}:
            tint="#dba2ff"
        elif token in {"blend","mix","draw","last","assert_eq","rgba","build"}:
            tint="#96c4ff"
        else:
            tint="#e3ebf7"
        if token.strip():
            wipe=(progress*unit*len(text)-(x-start))/(unit*len(token))
            # Each fragment keeps the same baseline. Optical cropping of
            # individual periods would otherwise make them float.
            key=("source",token,size)
            if key not in s.frames:
                from lettering import Art
                tile=Art(unit*len(token)+5,size*1.6)
                tile.text(1,size*.8,token,size,"white",480,"code")
                s.register(key,tile)
            s.sprite(key,x+unit*len(token)*.5,y,alpha=alpha,wipe=wipe,color=tint)
        x+=len(token)*unit
    return x


def code(s,t):
    s.setup(DEVELOP+t)
    # Use a real, fixed contact as the match point from the editorial
    # statement into the source and finally into the release browser.
    open_code=ease(t,1.9,2.80)
    if open_code<1.:
        a=(1.-open_code)
        s.type("开发 CyberHand，",242,395-80*open_code,119,LIGHT,600,"l",
               alpha=a*ramp(t,0,.32),track=-3)
        s.type("也用 CyberHand。",242,589-80*open_code,119,"#85eaff",620,"l",
               alpha=a*ramp(t,.56,.89),track=-3)
    x=mix(1394,1490,open_code)
    y=mix(327,399,open_code)
    scale=16.7-3.85*open_code+.55*math.sin(1.46*t)
    if open_code>0.:
        v=open_code
        s.camera(960,540,1.09-.105*v,-.063+.034*math.sin(.83*t),.026*math.cos(t*.94),-.009)
        s.rect(960,540,1760,909,"#0b111c",radius=31,shadow=49,alpha=v)
        s.rect(960,165,1757,2,"#344152",alpha=v)
        for n,hue in enumerate((RED,GOLD,MINT)):
            s.rect(124+28*n,125,13,13,hue,radius=7,alpha=v)
        s.type("CyberHand    /    crates    /    harness    /    src    /    pointer.rs",
               252,125,28,LIGHT,550,"l",alpha=v)
        s.rect(1244,468,2,605,"#344152",alpha=v)
        s.type("光标预览",1292,223,29,MUTED,520,"l",alpha=v)
        for n in range(14):
            s.rect(1294+36*n,487,1,433,"#24354a",alpha=v*.7)
        for n in range(12):
            s.rect(1528,289+n*36,470,1,"#24354a",alpha=v*.7)
        s.rect(x,487,2,427,"#55ceea",alpha=.52*v)
        s.rect(1528,y,470,2,"#55ceea",alpha=.52*v)
        s.type("(0, 0)",x-16,y-28,25,GOOD,550,"r","code",alpha=v)
        s.type("高光在变，落点不变。",1535,741,30,LIGHT,500,alpha=v)
        switch=ease(t,5.16,5.82)
        lines=[
            ("let glass = mix(CYAN, LILAC, wave);",3.13),
            ("",0.),
            ("blend(p.at, rgba(face, p.cover * opacity));",3.68),
            ("",0.),
            ("blend([0, 0], rgba(PEARL, 1.));",4.08)]
        test=[("let a = draw(0.);",5.38),("let b = draw(0.65);",5.78),
              ("",0.),("assert_eq!(a.last(), b.last());",6.05),("assert_eq!(a.len(), b.len());",6.41)]
        for seq,amount,title,nums in (
                (lines,1.-ramp(switch,0,.52),"绘制玻璃光标",(111,None,122,None,124)),
                (test,ramp(switch,.47,1.),"测试两帧的点击落点",(184,185,None,187,188))):
            if not amount:
                continue
            alpha=amount*v
            s.type(title,160,263,43,LIGHT,580,"l",alpha=alpha)
            s.type("CyberHand   /   edit" if seq is lines else "CyberHand   /   shell",
                   1173,265,28,GOOD,565,"r","code",alpha=alpha)
            for i,(line,when) in enumerate(seq):
                if not line:
                    continue
                py=376+i*78
                p=ramp(t,when-.37,when+.34) if i else 1.
                if nums[i]:
                    s.type(str(nums[i]),211,py,26,"#728499",510,"r","code",alpha=alpha)
                if (i==4 and seq is lines) or (i==3 and seq is test):
                    s.rect(715,py,950,65,"#183349",radius=9,alpha=.63*alpha)
                syntax(s,line,246,py,36,p,alpha)
                if .02<p<1:
                    s.rect(248+36*.55*len(line)*p,py,3,43,"#b4fbff",alpha=alpha)
        s.rect(960,794,1757,2,"#344152",alpha=v)
        s.type("TERMINAL",140,839,20,MUTED,660,"l",track=2,alpha=v)
        s.type("cargo test -p cyberhand-harness --release flowing_highlights",
               142,889,32,LIGHT,520,"l","code",wipe=ramp(t,6.66,7.35),alpha=v)
        s.type("test result: ok. 1 passed; 0 failed",142,947,34,GOOD,570,"l","code",
               alpha=ramp(t,7.75,7.93)*v)
    s.cursor(x,y,scale-.94*open_code,alpha=ramp(t,.15,.74),hit=t-7.83)
