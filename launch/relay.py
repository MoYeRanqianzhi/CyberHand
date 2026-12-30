"""A hand-off that can be followed all the way to the first video frame.

The three cursor contacts are defined in paper coordinates. A child cannot
drift away from the selected column or slide when the camera changes angle.
No UI represented here is attributed to the product's own editor.
"""
from math import sin,cos,pi,tau,exp
import numpy as np

from continuity import (REEL, FPS, ROLES, CACHE, ROOT, choose, ease, key, ramp,
                        clamp, arc, window, mix, site)
from paint import (Page, BLUE, SUB, MUTED, TEAL, BLACK, MILK, COLD, RED, HAIR,
                   GOLD, PURPLE, photo, rgb, fitted)
from arrival import asset, invitation, wave_ink, requests, guidelines, window_controls
from sheets import (SIGNUPS, SHEET, DECK, GRAPH, SCREEN, CENTER, AX, BX, TOP, STEP,
                    KNOTS_X, KNOTS_Y, spreadsheet, slide_ui, slide_back, slide_print,
                    plot_paper, plot_line, TOTAL)


def plot(c,x,y,k=1.,shown=1.,held=0.,glow=0.,lift=0.,angle=0.,alpha=1.):
    with c.place(x,y,k,angle=angle,lift=lift,alpha=alpha):
        c.box(0,0,762,403,"#fbfdff",r=15,shadow=23*glow)
        c.layer(asset(c,plot_paper),0,0,740,r=8)
        c.layer(asset(c,plot_line),0,0,740,wipe=shown)
        if held>.001:
            c.box(0,0,762,403,BLUE,r=15,stroke=2.3,a=held)
            for u in [-381,0,381]:
                for v in [-201.5,0,201.5]:
                    if u or v:
                        c.dot(u,v,7.5,BLUE,a=held)
                        c.dot(u,v,5.5,"white",a=held)
        for i,(u,v) in enumerate(zip(KNOTS_X,KNOTS_Y)):
            a=ramp(shown,u/740-.026,u/740+.04)
            if a<.001:continue
            rad=7.5*a*(1+.55*sin(pi*a))
            c.dot(u-370,v-190,rad,[TEAL,BLUE,"#6644cf"][i//4])
            c.dot(u-370,v-190,rad*.69,"#f8ffff")


def slide(c,filled=True):
    c.layer(asset(c,slide_ui),816,506,1632,1012,r=21,shadow=51,gloss=.045)
    c.layer(asset(c,slide_print) if filled else asset(c,slide_back,2),*CENTER,1104,621,shadow=12)
    if filled:
        c.layer(asset(c,slide_print),110.5,502,157,88,r=2)


def media_bin(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(877,851,"#fcfdff",2.5)
    p.box(0,0,877,65,"#edf1ff")
    p.icon("movie",41,32,26,PURPLE)
    p.text(74,32,L("开场片   /   素材","Opener   /   Media"),23,BLACK,610)
    window_controls(p,745,32)
    p.text(36,110,L("项目素材","Project media"),24,BLACK,620)
    p.icon("search",746,111,29,SUB)
    p.icon("grid",816,111,27,BLUE)
    for j,(s,i) in enumerate(zip(L(["灯带.mp4","舞台.png","发布会.png","开场.mp4","报名人数.png","片尾.mp4"],
                                     ["Light.mp4","Stage.png","Launch.png","Intro.mp4","Signups.png","Outro.mp4"]),
                               [192,62,-1,337,None,0])):
        x=37+(j%2)*418
        y=161+(j//2)*228
        w=378
        if i is None:
            p.box(x+39,y,w-78,169,"#edf4ff",9,"#97b7df",1.5)
            p.icon("plus",x+w/2,y+85,43,BLUE)
        elif i==-1:
            p.fit(slide_back(lang,0),x,y,w,169,9,crop=True)
        else:
            p.fit(photo(i),x,y,w,169,9,crop=True)
        p.icon("picture" if ".png" in s else "movie",x+10,y+192,19,BLUE)
        p.text(x+30,y+192,s,18,BLACK,515)
    return p


def book(c,t):
    c.layer(asset(c,spreadsheet),628,487,1256,974,r=18,shadow=57,gloss=.035)
    # The anchor is the header at A1. The bottom right handle reaches C13.
    v=ease(t,32,101)
    w=176+(BX-AX-176)*ease(t,32,65)
    h=STEP*(1+len(SIGNUPS)*v)
    x,y=AX+w*.5,TOP+h*.5
    a=ramp(t,21,28)
    c.box(x,y,w,h,"#00a587",a=.142*a)
    c.box(x,y,w+2,h+2,TEAL,stroke=3.3,a=a)
    c.box(AX+w,TOP+h,10,10,TEAL,a=a)
    u,v=arc(t,1,27,(445,461),(131,234),34)
    u=mix(u,AX+w-4,ease(t,29,63))
    v=mix(v,TOP+h-3,ease(t,29,58))
    if t>111:u,v=arc(t,111,159,(u,v),(568,122),22)
    if t>178:u,v=arc(t,178,218,(u,v),(778,401),62)
    hit=max(t-159 if t>=159 else -1,t-27 if t<159 else -1)
    c.pointer(u,v,2.26,"data",hit/60,a=window(t,0,16,243,299))


def data(c):
    t=c.n-REEL["data"]
    # A single moving camera keeps the plot's direction of travel clear,
    # even during the pass at the seam between the two applications.
    c.start(still=.38+.29*ramp(t,74,224),scale=1.14,soft=4)
    x,y,z,yaw,pitch,roll=key(t,
        (0,336,379,2.46,-.18,-.095,.076),(27,414,386,1.86,-.179,-.088,.063),
        (106,478,603,1.162,.143,.087,-.022),(159,569,421,1.071,.077,-.054,-.047),
        (248,789,523,1.338,-.093,.041,.007),(306,791,523,1.309,-.093,.041,.011),
        (368,1457,490,.916,-.153,-.084,.043),(456,2130,476,1.087,-.003,-.041,-.005),
        (520,2170,468,1.057,.037,.024,-.019),(601,2745,480,.756,.087,.062,-.022),
        (662,3388,521,1.099,.111,-.057,.041),(687,3430,509,1.064,.091,-.041,.014))
    c.camera(x,y,z,yaw,pitch,roll,.018)
    strength=ramp(t,-2,26)
    if t<463:
        with c.place(0,0,alpha=strength):
            book(c,t)
    # The deck has an empty chart well until the cursor lets go. Its
    # navigator receives the flattened, finished slide on the same frame.
    if t>197:
        with c.place(1334,-30,alpha=ramp(t,202,259)):
            slide(c,False)
            if t>431:c.layer(asset(c,slide_print),110.5,502,157,88,r=2)
    if t>=152 and t<655:
        a=ramp(t,160,181)
        position=arc(t,306,431,(794,512),(2267,488),128)
        traveling=window(t,288,324,403,440)
        s=(.81+.19*a)*mix(1.,.911,ease(t,334,431))*(1+.026*traveling)
        move=42*traveling
        angle=.062*traveling
        held=window(t,173,182,448,469)
        plot(c,*position,s,ease(t,175,254),held,1-ramp(t,412,438),move,angle,a)
        with c.place(*position,s,angle,lift=move):
            u,v=arc(t,195,290,(741,241),(208,-82),134)
            c.pointer(u,v,2.42,"slides",hit=(t-292)/60,a=window(t,208,249,465,505))
    if t>482:
        with c.place(3022,71,alpha=ramp(t,485,510)):
            c.layer(asset(c,media_bin),438.5,425.5,877,851,r=21,shadow=59)
    if t>448:
        ready=ramp(t,518,548)
        x,y=arc(t,513,629,(2115,488),(3248,772),128)
        slip=window(t,510,543,587,633)
        k=mix(1.,.272,ease(t,514,613))
        # On the final frame the size exactly matches the open slot.
        with c.place(x,y,k,-.043*slip,lift=52*slip):
            if t>513:
                c.layer(asset(c,slide_print),0,0,1104,621,r=7+15*slip,shadow=68*slip,
                        gloss=.23*slip,a=ramp(t,513,521))
            u,v=arc(t,453,503,(720,210),(225,73),139)
            c.pointer(u,v,mix(2.46,6.6,ready),"film",hit=(t-511)/60,a=window(t,454,474,634,668))
    if t>=637:
        c.box(3248,772,304,173,PURPLE,r=11,stroke=4,a=window(t,635,642,662,676))

from PIL import Image
from continuity import original
from sheets import tube


def art_board(lang):
    """This is the only place in the picture allowed to open the painting.
    Keep this out of both the reusable monitor list and the wall sampler.
    """
    p=Page(912,613,"#ebeff6",2)
    p.box(0,0,912,58,"#ffffff")
    p.icon("pen",34,29,24,BLUE)
    p.text(74,29,choose(lang,"江上.png","River.png"),22,BLACK,590)
    p.text(454,29,"66.7%   ·   RGB",17,SUB,510,"m")
    window_controls(p,774,30)
    p.box(0,58,56,555,"#f7f9ff")
    for j,icon in enumerate(["penpoint","pen","text","picture","search","grid","sliders"]):
        p.icon(icon,28,109+j*56,23,BLUE if j==0 else SUB)
    with Image.open(ROOT/".cache"/"sail.png") as boat:
        p.fit(boat,67,85,786,494,2,crop=True)
    for j,color in enumerate(["#eae5cb","#e8bb69","#c03916","#48525b","#277071","#173443","#0f2328"]):
        p.dot(882,103+j*46,14,color)
    p.text(74,596,"3840 × 2160",13,SUB)
    return p


def mixer_art(lang):
    p=Page(916,610,"#f5f7ff",2)
    p.box(0,0,916,63,"#ffffff")
    p.text(35,31,choose(lang,"开场片   /   混音","Opener   /   Mixer"),24,BLACK,650)
    window_controls(p,792,32)
    for j in range(4):
        x=41+j*222
        p.box(x-16,90,201,473,"#e2e8f4",12)
        p.text(x+84,134,choose(lang,["音乐","低频","音效","总线"],["Music","Bass","FX","Main"])[j],24,BLACK,610,"m")
        p.line(x+42,192,x+42,492,SUB,5)
        for i in range(16):
            y=194+i*20
            p.line(x+58,y,x+(80 if i%5==0 else 69),y,MUTED,1.3)
        p.text(x+85,529,["-2.1","-6.5","-4.3","0.0"][j],21,BLUE,510,"m","mono")
        for dx in [104,132]:
            p.box(x+dx,192,22,300,"#30374c",3)
    return p


def speaker_notes(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(916,610,"#fff",2)
    p.box(0,0,916,54,"#ecebf9")
    p.icon("text",33,27,24,PURPLE)
    p.text(64,27,L("双语字幕","Captions"),19,BLACK,570)
    window_controls(p,784,27)
    for i,word in enumerate(L(["周五晚","新品发布会","八点开场","产品演示","现场问答","感谢观看"],
                              ["This Friday","Product launch","Live at 8 PM","Live demo","Q&A","Thanks for watching"])):
        y=113+87*i
        p.text(44,y,f"0{i+1}",22,MUTED,530)
        p.text(116,y,f"00:00:{i*3:02}:00",21,BLUE,500,face="mono")
        p.text(373,y,word,32,BLACK,600)
        p.line(38,y+42,878,y+42)
    return p


def code_proof(lang):
    p=Page(916,610,"#fafbff",2)
    p.box(0,0,916,53,"#e9eff8")
    p.icon("code",31,27,23,BLUE)
    p.text(66,27,"pointer.rs",21,BLACK,590,face="mono")
    window_controls(p,790,27)
    lines=original("crates/harness/src/pointer.rs").splitlines()[110:127]
    for i,s in enumerate(lines):
        y=82+i*30
        p.text(49,y,str(i+111),16,MUTED,500,"r","mono")
        p.text(68,y,s,18,BLUE if "blend" in s else BLACK,500,"l","mono",maxw=816)
    return p


def small_plates(lang,kind):
    """Mid-field project work. These plates also supply cutaway material
    for the media pool. They contain no asset from a discarded pitch.
    """
    if kind=="notes":return speaker_notes(lang)
    if kind=="mix":return mixer_art(lang)
    if kind=="code":return code_proof(lang)
    if kind=="report":return requests(lang)
    if kind=="skill":return guidelines(lang)
    if kind=="table":return spreadsheet(lang).im.resize((1662,1288),Image.Resampling.LANCZOS)
    if kind=="sequence":return slide_back(lang,1).im.resize((1520,855),Image.Resampling.LANCZOS)
    if kind=="deck":return slide_print(lang).im.resize((1520,855),Image.Resampling.LANCZOS)
    if kind in ["signup","agenda","confirmation"]:
        with Image.open(site(lang)/(kind+"-1920.png")) as image:
            return image.convert("RGB").resize((1920,1080),Image.Resampling.LANCZOS)
    raise KeyError(kind)


def mix_surface(c,t):
    c.layer(asset(c,small_plates,"mix"),458,305,916,610,r=22,shadow=33)
    for j in range(4):
        x=41+j*222
        f=(t*.057+j*2.4)
        y=318+76*sin(f*.54)
        c.box(x+42,y,56,43,"white",r=8,shadow=8)
        c.line(x+19,y,x+65,y,BLUE,4)
        for i,dx in enumerate([104,132]):
            h=160+68*sin(t*.27+j*3+i*.3)+26*sin(t*.17+j)
            c.box(x+dx+11,492-h/2,16,h,["#14b892","#32abcf"][i],r=3)


def monitor(c,t,opening):
    c.box(0,0,938,622,"#fbfdff",r=25,shadow=38,gloss=.16)
    c.icon("movie",-425,-275,26,PURPLE)
    c.text(-394,-275,c.L("开场片","Opener"),25,BLACK,620,"l")
    c.text(420,-275,"4K   ·   60 fps",21,SUB,490,"r")
    # Perfectly match the full-bleed first frame of the moving negative.
    # The camera's final magnification is the reciprocal of this placement.
    c.layer(c.negative_frame("eight",0),0,0,896,504,r=3*(1-opening))
    c.icon("play",0,283,25,BLUE)
    c.icon("next",56,283,21,SUB)
    c.icon("back",-56,283,21,SUB)
    c.text(-420,283,"00:00:00:00",20,SUB,560,"l","mono")
    c.icon("sound",407,283,21,SUB)


TASKS=("notes","deck","table","sequence","mix","signup","report","confirmation","skill","agenda","code")
JOB={"notes":"copy","deck":"slides","sequence":"slides","mix":"mix","report":"data",
     "skill":"check","table":"data","signup":"web","confirmation":"invite","agenda":"web",
     "monitor":"film","invite":"invite","code":"code"}


def screens():
    """An irregular studio of independent desktops. Their geometry stays
    fixed, so flying past them never causes a reshuffle in the periphery.
    """
    rng=np.random.default_rng(83672)
    special={(-1,0):"invite",(-1,-1):"signup",(0,-1):"notes",(0,0):"monitor",
             (1,0):"mix",(0,1):"deck",(-1,1):"table",(1,-1):"agenda",(-2,0):"sequence"}
    out=[]
    for row in range(-4,5):
        for col in range(-5,6):
            q=abs(row)+abs(col)
            x=col*1023+(.0 if q<3 else rng.uniform(-35,38))
            y=row*710+(0 if q<3 else rng.uniform(-27,25))
            z=0. if q==0 else rng.uniform(-179,46)
            s=rng.uniform(-.024,.024) if q else 0.
            kind=special.get((col,row),TASKS[(col*4+row*6+int(rng.integers(0,3)))%len(TASKS)])
            out.append((z,x,y,s,kind,rng.random()*6.28))
    return sorted(out)


STUDIO=screens()


def team(c):
    t=c.n-REEL["team"]
    # First finish the invitation. Then follow the new hands as they fan
    # out, waiting just long enough for a viewer to name several jobs.
    x,y,z,yaw,pitch,roll=key(t,
        (0,-1154,68,1.74,-.158,.10,-.054),(62,-1067,13,1.48,.015,.083,.027),
        (147,-643,-491,1.05,.126,.15,.084),(212,-337,-189,.78,.151,.116,.055),
        (313,12,19,.322,-.119,-.178,-.052),(344,17,24,.307,-.103,-.144,-.053),
        (448,0,0,1920/896,0,0,0))
    camera_distance=4970
    c.start(base="#afccfd",still=.47,shine=.55,scale=1.18,soft=4.5)
    c.camera(x,y,z,yaw,pitch,roll,.012*(1-ramp(t,389,439)),lens=camera_distance)
    # The painter's window slides over the notes for a single short pass.
    # After it leaves, incoming hands are working only on launch materials.
    art=window(t,105,128,159,190)
    for dz,u,v,s,kind,ph in STUDIO:
        if abs(u-x)>1350/z+713 or abs(v-y)>917/z+563:continue
        with c.place(u,v,angle=s,lift=dz):
            if kind=="invite":
                with c.place(0,0,.625,origin=(700,484)):
                    invitation(c,c.index>=REEL["team"]+44,window(t,-27,-2,41,45),True)
                    if t<102:
                        a,b=arc(t,55,98,(530,674),(1054,345),77)
                        c.pointer(a,b,3.77,"invite",hit=(t-44)/60,a=1-ramp(t,80,102))
            elif kind=="monitor":
                monitor(c,t,ramp(t,405,445))
            elif kind=="mix":
                with c.place(-458,-305):mix_surface(c,t+ph*43)
            else:
                tex=asset(c,small_plates,kind)
                w=min(912.,617*tex.width/tex.height)
                c.layer(tex,0,0,w,r=22,shadow=41,gloss=.092)
                if kind=="notes":
                    c.box(0,-192+87*int((t*.028+ph)%6),864,76,PURPLE,r=9,a=.116)
                if kind=="table":
                    c.box(-134,-27,162,365,TEAL,a=.14)
                    c.box(-134,-27,162,365,TEAL,stroke=3)
                if kind=="code":
                    c.box(0,-224+30*int((t*.079+ph)%17),882,28,BLUE,a=.107)
                if kind=="deck":
                    c.box(125,5,571,304,BLUE,stroke=3,r=12)
                if kind=="signup" and u<0 and v<0:
                    c.pointer(-270+69*sin(.068*t),52+45*cos(.043*t),2.6,"web",a=window(t,64,98,207,247))
                if art>.001 and u==0 and v==-710:
                    c.layer(asset(c,art_board),137*(1-art),-142*(1-art),912,613,
                            r=22,shadow=49,a=art,rot=-.037*(1-art))
                    c.pointer(397,-39,2.41,"light",badge=False,a=art)
    # Hundreds of native accessibility pointers leave the same point on
    # cue, on curved and staggered paths. The distance and arrival radius
    # are different for each hand. Only the nearest tasks carry labels.
    for j,(dz,u,v,s,kind,ph) in enumerate(STUDIO):
        d=(u*u+v*v)**.5
        if d>5010:continue
        for h in range(3 if d>650 else 5):
            p=ph+2.09*h
            launch=153+9*h+ph*5+min(41,d*.008)
            remain=1-ramp(t,341+ph*4,383+ph*2)
            a=ramp(t,launch,launch+13)*remain
            if a<.002:continue
            f=ease(t,launch,launch+80+d*.006)
            bend=4*f*(1-f)
            spin=.67*sin(p*.97)
            tx=u+264*cos(p+.39*sin(.04*t+p))
            ty=v+154*sin(p+.68*cos(.051*t+ph))
            px=mix(-448,tx,f)-(ty+216)*bend*spin*.39
            py=mix(-216,ty,f)+(tx+448)*bend*spin*.26
            k=(4.2+2.22*bend)*(.71+.18*cos(p)+(.49 if h==0 else .0))*(.28+.72*ramp(f,0,.48))
            role=JOB[kind] if h==0 else ROLES[(int(ph*11)+h*3)%10]
            with c.place(px,py,lift=mix(115,dz,f)+446*bend):
                # Bare tips first. Wait for visible separation before
                # introducing badges, including near the centre of the fan.
                badge=ramp(f,.63,.87) if h==0 and d<3150 else 0.
                hit=(t-launch-83-d*.006)/60
                c.pointer(0,0,k,role,hit=hit,badge=False,a=a*(1-badge))
                c.pointer(0,0,k,role,hit=hit,badge=True,a=a*badge)
    # The operator's cursor resolves the hub and presses play.
    u,v=arc(t,257,379,(-448,-216),(3,284),137)
    c.pointer(u,v,mix(3.75,2.05,ramp(t,329,393)),hit=(t-380)/60,a=window(t,119,178,388,413))
