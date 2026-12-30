"""Check all twelve event pages, hand off the exception and re-run.

The receipts, images, pixel bounds and JSON belong to one successful
bilingual take. CLI and Harness are deliberately distinct. The intervening
agent review is a dramatization, with the model workflow shown separately
from the real, standalone JavaScript checker.
"""
from functools import lru_cache
from math import cos, sin, pi
from pathlib import Path
import json
import re

from continuity import (REEL, EDITOR, CACHE, ROOT, choose, ease, ramp, key, clamp, arc,
                        window, mix, read, site, FPS, original)
from paint import (Page, BLUE, SUB, MUTED, TEAL, BLACK, MILK, COLD, RED,
                   HAIR, GOLD, PURPLE, photo, gradient, metrics)
from arrival import asset, SPECTRUM, OCEAN, type_take, window_controls, invitation
from sheets import slide_print,slide_back
from console import time_text
from suite import programme

COMMAND="cyberhand run --file check-launch.js"
JS=ROOT/"launch"/"site"/"check-launch.js"
ROUTES=["agenda","confirmation","signup"]
SIZES=[(1920,1080),(1366,768),(820,1180),(390,844)]
MARK="#d33750"
OK="#00785d"


@lru_cache(4)
def result(lang,fixed):
    folder=site(lang,fixed)
    take=folder.parents[1]
    short=take/(take/"short.txt").read_text(encoding="utf-8").strip()
    record=read(short/(lang+"-"+folder.name+".json"))
    compare=read(folder/"run.json")
    assert record["status"]=="ok" and record["result"]==compare["result"]
    data=record["result"]
    assert data["checked"]==12 and data["passed"]==11+int(fixed)
    if not fixed:
        [miss]=data["issues"]
        assert miss["width"]==390 and miss["route"]=="signup"
        assert miss["found"][0]==time_text(lang,False) and miss["expected"]==time_text(lang,True)
    return data


@lru_cache(4)
def detail(lang,fixed):
    folder=site(lang,fixed)
    source=folder/(folder/"details.txt").read_text(encoding="utf-8").strip()
    return source,{item["name"]:item for item in read(source/"negative.json")["result"]}


@lru_cache(4)
def boxes(lang,fixed):
    return read(site(lang,fixed)/"bounds.json")


def language(lang):
    return choose(lang,["活动日程","入场券","报名页"],["Schedule","Ticket","Sign-up page"])


def browser_top(lang):
    p=Page(1720,105,"#e5ecf6",2)
    p.box(19,10,373,40,"#ffffff",9)
    p.box(19,39,373,11,"#ffffff")
    p.icon("dial",48,31,21,BLUE)
    p.text(71,31,choose(lang,"新品发布会   |   周五直播","Product launch   |   Friday Live"),17,BLACK,540)
    p.icon("x",365,31,16,SUB)
    p.icon("plus",423,30,19,SUB)
    window_controls(p,1586,25)
    p.box(0,50,1720,55,"#ffffff")
    p.icon("left",32,77,19,BLACK)
    p.icon("right",76,77,19,MUTED)
    p.box(113,58,1470,39,"#eff3f9",21)
    p.icon("sliders",136,77,20,SUB)
    p.text(169,77,"127.0.0.1:49316/signup",17,BLACK,510)
    p.icon("star",1555,77,19,SUB)
    p.icon("download",1629,77,20,SUB)
    p.icon("more",1682,77,21,SUB)
    return p


def signup(c,correct=False):
    c.box(0,-52.5,1720,1072.5,"#ffffff",r=19,shadow=47)
    c.layer(site(c.lang,correct)/"signup-1920.png",0,0,1720,967.5,r=11)
    c.layer(asset(c,browser_top),0,-536.25,1720,105,r=9)


def terminal(c,t,repeat=False):
    """The line is exactly as checked in site/live_check.py. A prompt
    and window decoration are part of the stage terminal, not the CLI."""
    a=window(t,0,26,169,224)
    if a<=0:return
    with c.place(960,612+197*(1-a),.87+.13*a,angle=-.033*(1-a),alpha=a):
        c.glass(0,0,1620,338,r=47,thickness=18,dye=.87,frost=34,shadow=67)
        c.icon("shell",-740,-100,37,BLUE)
        c.text(-700,-100,"Terminal",27,BLACK,580,"l")
        c.text(-516,-100,"launch / site",24,SUB,470,"l","mono")
        c.line(-772,-51,772,-51,HAIR,1.7)
        c.icon("more",734,-101,34,SUB)
        c.text(-734,54,">",64,TEAL,650,face="mono")
        pos=min(len(COMMAND),round(len(COMMAND)*ramp(t,16,110))) if not repeat else len(COMMAND)
        piece=COMMAND[:pos]
        # The title compositor crops invisible bearings. Start each run
        # on an inked glyph and put spaces in the measured prefix.
        for j,k,col in [(0,13,BLUE),(14,20,PURPLE),(21,len(COMMAND),BLACK)]:
            part=piece[j:k]
            if not part.strip():continue
            posx=-675+metrics(COMMAND[:j],65,580,"mono",d=4)
            c.text(posx,54,part,65,col,580,"l",face="mono",track=0.)
        if t<151 and (t<110 or int(t/16)%2==0):
            c.box(-670+metrics(piece,65,580,"mono",d=4),54,5,70,BLUE)


def syntax(p,x,y,s,size,weight=510,ink=BLACK):
    """Colour only contiguous substrings of the supplied source. Preserve
    spaces through the font's measured advance, including in empty tokens.
    """
    token=re.compile(r'("(?:[^"\\]|\\.)*"|//.*|\b(?:const|for|of|await|let|return|if|fn|pub|mod|use|mut|as|in|true|false|assert_eq|assert|test|String|Ok|Result)\b|\b\d+\.?\d*|\.[a-zA-Z_]+|[{}\[\]():,;=<>?!]+)')
    for part in token.split(s):
        if not part:continue
        if part.startswith('"'):color="#047559"
        elif part.startswith("//"):color="#6b7990"
        elif part[0].isdigit():color="#a33d88"
        elif part.startswith("."):color="#135aaa"
        elif part[0].isalpha() and token.fullmatch(part):color=PURPLE
        elif part[0] in "{}[]():,;=<>?!":color="#455470"
        else:color=ink
        x+=p.text(x,y,part,size,color,weight,face="mono")
    return x


def script_page(lang):
    lines=JS.read_text(encoding="utf-8").splitlines()
    p=Page(1470,757,"#ffffff",2.5)
    p.box(0,0,1470,75,"#edf3fd")
    p.icon("code",46,38,27,BLUE)
    p.text(81,38,JS.name,26,BLACK,570,face="mono")
    p.icon("more",1415,36,28,SUB)
    # Fold the viewport plumbing by its actual line numbers so a reader
    # can see the loop, the comparison and the failing case in one view.
    # Every visible character still comes from the executed file.
    rows=(6,7,8,9,None,13,None,20,21,22,None,42,43,44,45,46,47)
    assert "const sizes" in lines[5] and "issues.push" in lines[45]
    for i,num in enumerate(rows):
        y=107+i*38
        if num is None:
            p.line(25,y,75,y,"#adc4df")
            p.icon("more",127,y,28,MUTED)
            continue
        p.text(64,y,str(num),20,MUTED,510,"r","mono")
        assert syntax(p,106,y,lines[num-1],26)<p.w-30
    return p


def launch(c,t):
    # The photograph on both sides of the cut is the exact final negative.
    # First move the web page into place, then expose the command over it.
    v=ease(t,11,95)
    c.start(still=.91,soft=4)
    c.camera(960,540,1.,-.071*v,.041*v,-.027*v,.012)
    with c.place(960,540+43*v,mix(1920/1720,.847,v),alpha=1-ramp(t,187,235)):
        signup(c)
    if t<25:
        c.layer(c.negative_frame("eight",337),960,540,1920,1080,a=1-ramp(t,1,25))
    c.camera()
    shadow=ramp(t,49,103)
    c.box(960,540,1920,1080,"#eaf2ff",a=.58*shadow*(1-ramp(t,187,235)))
    alpha=window(t,49,102,184,210)
    c.text(960,263,c.L("发布之前，检查所有页面。","Check every page before launch."),
           76,BLACK,654,a=alpha,maxw=1630)
    # The terminal leaves through the upper edge. Its type and the
    # incoming fold must never cross-dissolve over one another.
    lift=ease(t,204,242)
    if lift<1.:
        with c.place(0,-684*lift,alpha=1-ramp(t,208,240)):
            terminal(c,t-55)
    if t>220:
        a=window(t,220,252,330,361)
        with c.place(960,573+713*(1-ramp(t,220,263)),.96+.07*ramp(t,224,340),
                     angle=.027-.044*ramp(t,223,358),alpha=a):
            c.layer(asset(c,script_page),0,0,1470,r=27,shadow=64)
            c.box(0,-251,1434,77,"#5096ec",a=.11,r=7)
            c.box(0,300,1434,77,"#5096ec",a=.117*ramp(t,264,301),r=7)
            c.pointer(*arc(t,260,319,(-78,-211),(266,307),124),2.21,"code",a=window(t,242,267,316,345))
            c.text(0,-463,c.L("3 个页面，4 种尺寸。","3 pages. 4 screen sizes."),66,
                   BLACK,669,a=ramp(t,239,259))


def plate(c,j,idx,correct,checked,passed,alpha=1.):
    route=ROUTES[j]
    w,h=SIZES[idx]
    name=route+"-"+str(w)
    screen=site(c.lang,correct)/(name+".png")
    if idx<2:
        tw=583 if idx==0 else 557
        th=tw*h/w
    else:
        th=609 if idx==2 else 651
        tw=th*w/h
    scale=tw/w
    # The real viewport bounds, not an approximate typographic baseline,
    # decide where the travelling inspection ring settles.
    [(x,y,dx,dy)]=boxes(c.lang,correct)[name]
    u,v=(x+dx/2-w/2)*scale,(y+dy/2-h/2)*scale
    c.glass(0,0,tw+22,th+22,r=19,thickness=6,dye=.38,shadow=38)
    c.layer(screen,0,0,tw,th,r=10)
    c.text(0,th/2+66,language(c.lang)[j],33,BLACK,600)
    ink=OK if passed else MARK
    if checked>.001:
        rad=29+21*(1-checked)
        c.box(u,v,dx*scale+22+42*(1-checked),dy*scale+14+33*(1-checked),ink,r=7,
              stroke=3,a=checked)
        c.dot(tw/2-10,-th/2+11,rad+3,"white",a=checked,shadow=6)
        c.dot(tw/2-10,-th/2+11,rad,ink,a=checked)
        c.icon("check" if passed else "x",tw/2-10,-th/2+11,32,"white",a=checked)


def flyby(c,t,fixed):
    # Three shots at the same CSS width travel as a group. A new group
    # enters from below while the last recedes into the environment.
    c.start(base="#c8dfef",still=.41,shine=.3,soft=4)
    c.camera(960,540,1.,.073*sin(t*.015),.053*cos(t*.013),-.022*sin(t*.018),.014)
    a=ramp(t,-8,14)
    # Scroll successive sets in phase. Even at half travel the previous
    # phone must remain one entire screen pitch clear of its successor.
    c.p["paper"]=c.t,float(c.w),1.,1.
    for idx,(w,h) in enumerate(SIZES):
        local=t-idx*85
        if local< -16 or (local>=109 and idx<3):continue
        for j in range(3):
            start=ease(local,-14+j*3,14+j*3)
            end=ease(local,71+j*3,99+j*3) if idx<3 else 0.
            at=ramp(start,.09,.91)*(1-ramp(end,.09,.91))*a
            x=960+(j-1)*[633,616,552,485][idx]
            y=548+(1-start)*795-795*end
            if at<.003:continue
            good=fixed or idx!=3 or j!=2
            check=ramp(local,18+20*j,32+20*j)
            with c.place(x,y,(.84+.16*start)*(1-.12*end),angle=.046*(1-at),
                         lift=-83*(1-at),alpha=at):
                plate(c,j,idx,fixed,check,good)
    c.p["paper"]=c.t,float(c.w),1.,0.
    # A clean optical ground above the pages, independent of camera angle.
    c.camera()
    iw=min(3,max(0,int((round(t)-3)//85)))
    w,h=SIZES[iw]
    c.text(960,107,f"{w} × {h}",64,BLACK,651,face="en",a=a)
    c.text(155,106,"cyberhand run",34,BLUE,620,"l","mono",a=a)
    # Do not equate the final JSON status with all pages passing.
    done=sum(t>=85*i+25+j*20 for i in range(4) for j in range(3))
    c.text(1764,106,c.L(f"已查 {done} 项",f"{done} checked"),33,BLACK,611,"r",a=a)
    u,v=arc((t%85),8,64,(471,729),(1470,745),181)
    if t>255+64:u,v=1470,745
    c.pointer(u,v,2.28,"check",a=window(t,4,21,318,352))
    if t>333:c.box(960,540,1920,1080,"#e5eeff",a=ramp(t,333,357)*.85)

def crop(c,name,correct,cx,cy,width,height,zoom,focus,mark,annotation=True,caption=True):
    path,manifest=detail(c.lang,correct)
    data=manifest[name]
    info=data["time"]
    box=data["clip"]
    mobile=name=="footer"
    x,y,w,h=info["bounds"]
    ax,ay=x+w/2-box["x"],y+h/2-box["y"]
    sw,sh=width/zoom,height/zoom
    sx=min(box["width"]-sw,max(0.,ax-sw*focus[0]))
    sy=min(box["height"]-sh,max(0.,ay-sh*focus[1]))
    uv=(sx/box["width"],sy/box["height"],sw/box["width"],sh/box["height"])
    # No upsample of the web content. Allow for the design-to-UHD factor
    # and the explicitly specified browser density in the capture manifest.
    assert zoom*c.zoom*2<=info["ratio"]+.001
    u=cx-width/2+(ax-sx)*zoom
    v=cy-height/2+(ay-sy)*zoom
    col=MARK if mobile and not correct else OK
    c.glass(cx,cy,width+29,height+29,r=49,thickness=13,dye=.34,frost=25,shadow=66)
    c.layer(path/(name+".png"),cx,cy,width,height,r=34,uv=uv)
    if caption:
        label=c.L("手机报名页","Mobile sign-up") if mobile else c.L("桌面报名页","Desktop sign-up")
        c.text(cx-width/2+6,cy-height/2-78,label,39,BLACK,645,"l")
        c.text(cx+width/2-9,cy-height/2-78,str(data["width"])+" px",28,SUB,510,"r","mono")
    if annotation:
        c.box(u,v+1,w*zoom+45,h*zoom+26,col,r=16,stroke=5,a=mark)
    return u,v,w*zoom,h*zoom


def conflict(c,t,correct=False):
    record=result(c.lang,correct)
    a=ramp(t,-8,17)
    c.start("#dfeafd",still=.37,soft=4)
    show=1. if correct else ease(t,75,155)
    k=mix(.99,1.,show)
    c.camera(960,540,k,0.,0.,0.)
    # Begin on the mobile footer alone. Its left edge slides to the right
    # just as the equivalent area of the desktop site comes into view.
    if show>0.:
        with c.place(-327*(1-show),0,alpha=show):
            left=crop(c,"desktop",correct,503,582,755,285,2.29,(.691,.49),
                      ramp(t,137,160) if not correct else 1.)
    with c.place(0,0,alpha=a):
        u,v,w,h=crop(c,"footer",correct,mix(960,1417,show),mix(540,582,show),
                     mix(1477,687,show),mix(778,285,show),mix(3.8,3.95,show),
                     (.29,mix(.707,.625,show)),ramp(t,42,72),caption=False)
        label=c.L("手机报名页","Mobile sign-up")
        c.text(mix(225,1081,show),mix(92,360,show),label,39,BLACK,648,"l")
        c.text(mix(1686,1754,show),mix(92,360,show),"390 px",28,SUB,510,"r","mono")
        endpoint=u+w*.5+9,v+h*.5+12
        p,q=arc(t,5,57,(1470,794),endpoint,86)
        c.pointer(p,q,2.39,"web",a=window(t,3,24,175,214))
    col=OK if correct else MARK
    total,count=record["checked"],record["passed"]
    line=c.L("全部通过。","All checks passed.") if correct else c.L("手机底栏还是七点。","The mobile footer still says 7 PM.")
    # The moving phone's “390 px” label passes through the right side
    # of the headline. Hold the conclusion until the label has descended
    # below its baseline. Both columns then finish on the same beat.
    headline=ramp(show,.408,.962)
    c.text(107,131,f"{count} / {total}",86,col,677,"l",a=headline)
    c.text(1812,131,line,63,BLACK,656,"r",a=headline,maxw=1220)
    if not correct:
        [issue]=record["issues"]
        summary=json.dumps(issue,ensure_ascii=False,separators=(", ",": "))
    else:
        summary=json.dumps(record,ensure_ascii=False,separators=(", ",": "))
    code=ramp(t,141,173) if not correct else ramp(t,9,30)
    c.text(114,868,"run.json",29,BLUE,620,"l","mono",a=code)
    c.text(340,868,summary,31,BLACK,490,"l","mono",a=code,maxw=1490)


def workflow(lang):
    p=Page(1390,510,"#f9fcff",3)
    p.box(0,0,1390,72,"#edf3fd")
    p.icon("code",42,36,28,BLUE)
    p.text(80,36,"Harness     /     run",26,BLACK,620,face="mono")
    p.icon("more",1337,36,26,SUB)
    lines=(JS.parent/"review.js").read_text(encoding="utf-8").splitlines()[4:]
    for i,line in enumerate(lines):
        p.text(55,104+i*41,str(i+1),19,MUTED,500,"r","mono")
        syntax(p,92,104+i*41,line,29)
    return p


def review(c,n):
    t=n-REEL["review"]
    if c.index<EDITOR["review"][0]+EDITOR["review"][1]:
        type_take(c,"review")
        # A film caption outside the measured native plate. The three
        # highlights remain the production activation shader's own work.
        a=window(t,12,36,169,210)
        c.text(960,289,c.L("Ultrahand 并行协作","Parallel work with Ultrahand"),
               60,BLACK,649,a=a)
        return
    t-=225
    c.start(still=1,soft=3*ramp(t,-4,17))
    v=window(t,-1,18,121,143)
    c.camera(960,540,.924+.089*ramp(t,0,142),-.048,.027,-.018,.006)
    with c.place(960,535+80*(1-v),alpha=v):
        c.glass(0,0,1418,538,r=39,thickness=14,dye=.56,shadow=53)
        c.layer(asset(c,workflow),0,0,1390,r=26)
        c.text(0,-389,c.L("只复核这一个冲突。","A second check on the one mismatch."),
               70,BLACK,647,maxw=1533)
        c.box(0,-110,1320,40,BLUE,a=.118*window(t,10,28,77,103),r=6)
        c.box(0,53,1320,40,TEAL,a=.129*ramp(t,70,97),r=6)
        c.pointer(*arc(t,16,57,(-447,211),(-127,-105),85),2.23,"web",a=window(t,3,20,79,113))
        c.pointer(*arc(t,47,96,(733,-168),(215,69),-89),2.46,"check",a=ramp(t,46,72))
        c.text(0,386,c.L("报名页   /   手机底栏   /   19:00","Sign-up page   /   Mobile footer   /   7 PM"),
               44,BLACK,600,a=ramp(t,52,78))


def fix_page(lang):
    p=Page(842,709,"#fff",3)
    p.box(0,0,842,88,"#eaf0fa")
    p.icon("code",53,44,32,BLUE)
    p.text(94,44,"mobile-copy.json",30,BLACK,612,face="mono")
    p.icon("more",775,43,28,SUB)
    for j,s in enumerate((site(lang)/"mobile-copy.json").read_text(encoding="utf-8").splitlines()):
        y=194+76*j
        p.text(66,y,str(j+1),28,MUTED,520,"r","mono")
        syntax(p,108,y,s if j!=2 else s.split(': "')[0]+": ",44)
    p.box(0,642,842,67,"#f1f6fb")
    p.text(45,677,"JSON",22,BLUE,580)
    p.text(795,677,"UTF-8",21,SUB,500,"r")
    return p


def fix(c,t):
    if c.index>=REEL["fix"]+344:
        return flyby(c,(t-344)*3.37,True)
    c.start(still=1.-.45*ramp(t,0,47),soft=4)
    correct=c.index>=REEL["fix"]+121
    raw=read(site(c.lang,correct)/"mobile-copy.json")["signup"]["time"]
    assert raw==time_text(c.lang,correct)
    a=window(t,-1,28,166,211)
    away=ease(t,153,211)
    c.camera(960,540,.945+.043*ramp(t,0,220),-.061,.016,-.022,.01)
    with c.place(88+171*(1-a)-1008*away,185,alpha=a):
        c.layer(asset(c,fix_page),421,354.5,842,r=31,shadow=61)
        start=108+metrics('    "time": ',44,510,"mono")
        w=metrics('"'+raw+'"',44,510,"mono")
        c.box(start+w/2,346,w+5,61,"#bfddff",r=3,a=window(t,47,73,116,122))
        c.text(start,346,'"'+raw+'"',44,OK if correct else MARK,580,"l","mono",track=0)
        c.box(start+w+4,346,3,54,BLUE,a=window(t,119,122,159,173))
        c.pointer(*arc(t,20,74,(324,512),(start+w,358),62),2.48,"code",a=window(t,12,34,132,174))
    with c.place(177*(1-a)+626*away,0,alpha=a):
        crop(c,"footer",correct,1395,577,675,543,3.81,(.31,.61),.88)
        c.text(1388,939,c.L("只改这一处。","Just this field."),43,BLACK,614)
    c.camera()
    if t>191:terminal(c,t-191,True)
    if t>322:c.box(960,540,1920,1080,"#e5eeff",a=ramp(t,322,344)*.84)
    if 217<t<344:
        c.text(960,270,c.L("原样再跑一次。","Run the same check again."),78,BLACK,670,
               a=window(t,217,240,312,343))


def checks(c):
    n=c.n
    if c.index<REEL["run"]+355:return launch(c,n-REEL["run"])
    if c.index<REEL["run"]+711:return flyby(c,n-REEL["run"]-355,False)
    if c.index<REEL["review"]:return conflict(c,n-REEL["run"]-711)
    if c.index<EDITOR["fix"][0]:return review(c,n)
    if c.index<REEL["fix"]:
        type_take(c,"fix")
        # The next request is a natural example of carrying an edit into
        # a second check. Name the opt-in mode outside the editor. Its
        # activation travels along the product's actual polished edge.
        t=n-EDITOR["fix"][0]
        a=window(t,6,27,151,187)
        c.text(960,289,c.L("持续模式 · 多轮执行与检查","Persistent mode · Run, check, repeat"),
               60,BLACK,649,a=a,maxw=1490)
        return
    if c.index<REEL["deliver"]:return fix(c,n-REEL["fix"])
    return delivery(c,n-REEL["deliver"])

def handoff(c,t):
    """A tabletop dolly past the four files going back to the producer.
    They fan out from the centre into a single, readable delivery spread.
    All clocks now agree. The invitation remains a draft until sign-off.
    """
    final=ease(t,276,395)
    close=ramp(t,425,503)
    c.start(still=.74+.26*close,soft=3*(1-close))
    x,y,z,yaw,pitch,roll=key(t,
        (-12,-341,525,1.33,-.19,.119,.078),(38,169,455,1.16,-.137,.126,.052),
        (138,901,512,1.07,.083,.138,-.051),(247,1738,538,1.02,.147,.049,-.041),
        (385,960,515,.917,-.034,-.026,.011),(508,960,540,.744,.031,-.068,-.014))
    c.camera(x,y,z,yaw,pitch,roll,.019)
    opacity=ramp(t,-10,24)*(1-close)
    labels=c.L(["邀请函","演示稿","报名页","开场片"],["Invitation","Slides","Sign-up page","Opening film"])
    target=[(481,284),(1439,284),(481,822),(1439,822)]
    for i,(u,v) in enumerate(target):
        lag=i*7
        f=ease(t,266+lag,391+lag)
        x=mix(i*978-225,u,f)
        y=mix(512+68*sin(i*2.8)-36*sin(.026*t+i),v,f)
        a=window(t,-10+i*7,17+i*7,429+i*6,482+i*6)
        if a<.001:continue
        angle=mix(.05*cos(i*2+t*.009),0,f)-.09*close
        alpha=a*opacity
        k=mix(1.,.892,f)
        with c.place(x,y,k,angle,lift=32*cos(i*3)*(1-f),alpha=alpha):
            c.glass(0,0,930,523,r=38,thickness=13,dye=.47,frost=28,shadow=48)
            if i==0:
                # The invite itself is the same print used in the email.
                from arrival import invite_art
                c.layer(asset(c,invite_art),0,0,887,436,r=15)
                c.text(-282,66,time_text(c.lang,True),68,BLUE,650,"l",stops=SPECTRUM)
                c.text(-402,-84,"CyberHand",51,BLACK,680,"l","brand")
                c.text(-402,-24,c.L("新品发布会","Product launch"),38,BLACK,640,"l")
                c.text(-402,66,c.L("周五晚","Friday"),23,SUB,530,"l")
            elif i==1:
                c.layer(asset(c,slide_print),0,0,876,493,r=24)
            elif i==2:
                c.layer(site(c.lang,True)/"signup-1920.png",0,0,876,493,r=24)
            else:
                f0=min(337,max(0,c.index-REEL["deliver"]-153-54))
                with c.place(0,0,876/1920,origin=(960,540)):
                    programme(c,f0,True)
            # A corner tab belongs to the wrapping, outside the screenshot.
            width=c.L([184,184,184,184],[225,166,245,249])[i]
            px=417-width*.5
            c.box(px,-223,width,65,"#fcffff",r=36,shadow=16)
            c.dot(px-width/2+34,-223,18,TEAL)
            c.icon("check",px-width/2+34,-223,22,"white")
            c.text(px+19,-223,labels[i],29,BLACK,593)
    c.camera()
    a=window(t,31,62,253,304)
    c.text(960,122,c.L("四份材料，准备就绪。","Ready for your approval."),64,BLACK,639,a=a)
    c.pointer(*arc(t,292,448,(1141,1076),(1591,971),156),2.37,a=window(t,281,326,420,487))


def delivery(c,t):
    if c.index>=EDITOR["go"][0]:return type_take(c,"go")
    if c.index<REEL["deliver"]+153:return conflict(c,t,True)
    handoff(c,t-153)
