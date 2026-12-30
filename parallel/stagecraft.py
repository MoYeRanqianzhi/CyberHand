"""From a handful of working files to an audience-facing screen.

The cards are editorial views of the example package. The words on the
audio card follow an actual guide recording. That voice is never printed
to the music bus. Skills and MCP are capability illustrations. All crowd
motion is film choreography, not a simultaneous physical input test.
"""
from functools import lru_cache
from math import cos,sin,hypot
import moderngl as gl
import numpy as np

from timeline import HERE,CACHE,ROOT,REEL,arc,mix,clamp,ease,ramp,window
from paintroom import path
from camera import picture,shader
from paint import (BLACK,BLUE,TEAL,RED,PURPLE,GOLD,HAIR,MUTED,SUB,Page)
from event import (take,still,art,canvas,complete,recording,envelope,guide,
                   script,lightplot,titles,BRIEF,SCREEN,TOTAL)
from arrival import requests,asset,SPECTRUM,OCEAN
from relay import book,spreadsheet,STUDIO
from growth import trace


def iris(c,i):
    f=take(int(min(149,max(0,i))),c.proof)
    if "tests" in f.parent.name:c.uncut.add("iris")
    return c.lib.play("pavilion",str(f),lambda:picture(f))


def card(c,t,i,progress):
    L=c.L
    c.glass(0,0,980,736,r=67,thickness=22,dye=.71,frost=29,shadow=54)
    c.icon(["picture","wave","movie"][i],-411,-297,41,[PURPLE,BLUE,RED][i])
    text=L(["灯光.png","会议录音.wav","开场参考.mp4"],["Lights.png","Meeting.wav","Opener.mp4"])
    c.text(-369,-297,text[i],35,BLACK,641,"l")
    c.text(415,-296,["3840 × 2160","22.05 kHz","60 fps"][i],27,SUB,543,"r")
    c.line(-423,-241,423,-241,HAIR,1.7)
    if i==0:
        c.layer(take(149,c.proof),0,10,846,r=22)
        # Swatches are sampled from this actual light study.
        for j,(x,y) in enumerate([(483,105),(579,155),(627,215),(579,329),(675,329),(723,266)]):
            color=swatch(x,y)
            col="#%02x%02x%02x"%color
            f=ease(t,8+j*2,45+j*3)
            u,v=mix(x-423,(j-2.5)*131,f),mix(10+(y-270)*.881,288,f)
            a=ramp(t,6+2*j,11+2*j)
            c.dot(u,v,8+27*f,"white",shadow=9,a=a)
            c.dot(u,v,6+24*f,col,a=a,gloss=.48)
    elif i==1:
        # Two versions of the actual same waveform make a sharp wipe at
        # the read head. Never stretch the guide to the visible stage time.
        dur,_=recording(c.lang)
        c.layer(asset(c,envelope,True),0,-50,849)
        c.layer(asset(c,envelope),0,-50,849,wipe=progress)
        x=-424+848*progress
        c.line(x,-205,x,112,BLUE,3)
        c.dot(x,-206,7,BLUE)
        for j in range(int(dur)+1):
            x=-424+848*j/dur
            c.line(x,114,x,128,MUTED,1.4)
            c.text(x,148,f"0:0{j}",20,SUB,face="mono")
        c.text(0,245,BRIEF[c.lang]["recording"],L(40,39),BLACK,615,maxw=839)
    else:
        n=min(149,max(0,c.index-1850-22))
        c.layer(iris(c,n),0,3,818,r=20)
        c.line(-398,278,391,278,"#b7c8df",6)
        c.line(-398,278,-398+789*n/150,278,BLUE,6)
        c.dot(-398+789*n/150,278,10,BLUE)
        c.text(-393,320,f"00:00:{n//60:02}:{n%60:02}",24,SUB,539,"l","mono")
        c.icon("pause",0,323,24,BLUE)
        c.text(389,320,"00:00:02:30",24,SUB,539,"r","mono")


@lru_cache(6)
def swatch(x,y):
    return still(149).resize((846,540)).getpixel((x,y))


def intake(c,t):
    # Photograph all three files at once. They are not sequential
    # requests in the product editor. The orbit finds details in turn.
    c.start(still=.63,soft=4.8,scale=1.24)
    x,y,k,u,v,r=path(t,(0,-652,79,1.51,-.25,.047,-.076),
             (23,-601,76,1.31,-.126,.009,-.039),(49,-411,118,1.067,-.098,.046,-.028),
             (78,13,138,1.41,.089,-.044,.021),(102,103,91,1.296,.06,-.012,.019),
             (129,618,100,1.167,.184,.048,.043),(156,574,88,.939,.108,.003,.033),
             (181,5,0,.636,.042,.052,.013),(200,0,20,.599,-.05,.039,-.017))
    c.camera(x,y-67,k*.841,u,v,r,.005)
    progress=ramp(t,35,128)
    for i in [0,2,1]:
        a=window(t,-8+4*i,11+4*i,181+i*3,203+i*3)
        with c.place((i-1)*1050,97+153*(1-a),.96,angle=(i-1)*.024,lift=(1-a)*-250,alpha=a):
            card(c,t,i,progress)
            pos=[arc(t,10,50,(280,37),(-311,278),55),
                 (progress*831-413,-173+27*sin(t*.073)),
                 arc(t,109,148,(-237,89),(212,263),-43)][i]
            c.pointer(*pos,2.1,["light","notes","film"][i],hit=(t-(17+52*i))/60,
                      a=window(t,7+35*i,25+31*i,153,180))
    c.camera()
    a=window(t,0,12,175,198)
    with c.place(960,97+23*(1-a),.89,alpha=a):
        c.glass(0,0,1188,132,r=66,thickness=13,dye=.829,frost=21,shadow=35)
        c.text(-472,0,"read",59,BLUE,641,"c","mono")
        c.line(-359,-29,-359,29,"#abb9cf",2.25)
        c.text(100,0,c.L("读取图片、音频和视频。","Read images, audio and video."),c.L(58,54),
               BLACK,651,maxw=842)


def protocols(c,t):
    c.start(still=.63,soft=4.8,scale=1.24)
    x,y,k,u,v,r=path(t,(0,570,547,1.16,-.139,.038,-.037),
                  (32,753,547,1.031,-.061,.009,-.018),
                  (81,1025,549,.98,.027,-.031,.013),
                  (99,1225,562,1.027,.078,.027,.028),
                  (125,1436,705,1.79,.162,.031,.053))
    c.camera(x,y,k,u,v,r,.006)
    for i,(fn,x,tag,col,label,sh) in enumerate([
          (guide,525,"Skills",BLUE,c.L("按项目规范制作","Follow the project guide"),891),
          (requests,1440,"MCP",TEAL,c.L("取回报名数据","Fetch signup data"),779)]):
        a=window(t,-3+i*8,19+8*i,112+i*5,126+8*i)
        with c.place(x,576+89*(1-a),.962+.03*i,angle=-.009+.022*i,alpha=a):
            c.text(-sh*.5,-403,tag,71,col,695,"l","brand")
            c.text(-sh*.5+243,-399,label,39,BLACK,608,"l",maxw=612)
            c.glass(0,0,sh+29,675,r=41,thickness=14,dye=.32,frost=22,shadow=49)
            c.layer(asset(c,fn),0,0,sh,r=25,gloss=.037)
            if i:
                a2=ramp(t,59,93)
                c.box(0,266*a2-126,sh-74,64,col,a=.12*a2,r=12)
                px,py=arc(t,48,93,(237,-80),(81,148),87)
                c.pointer(px,py,2.26,"data",hit=(t-91)/60,a=window(t,28,54,111,122))
            else:
                a2=ramp(t,12,56)
                c.box(-15,99+142*a2,745,55,BLUE,a=.094,r=12)
                c.pointer(198-141*a2,99+142*a2,2.23,"slides",hit=(t-55)/60,
                          a=window(t,11,20,66,95))


def relay(c,t):
    # Keep the cursor and chart in the same coordinate system across the
    # two windows. The plot is the finished slide, including its counters.
    # It has exactly the same pixel positions the moment the mouse lets go.
    c.start(still=.53,soft=4.2,scale=1.21)
    x,y,k,u,v,r=path(t,(0,379,368,2.14,-.221,-.075,.055),
                 (40,502,550,1.236,-.064,.057,.022),(64,570,445,1.208,.034,.033,-.012),
                 (94,719,512,1.368,.089,-.02,-.039),(147,772,508,1.546,.061,.014,-.016),
                 (193,822,496,1.38,.076,.042,-.011),(230,1457,465,.90,-.11,-.037,.052),
                 (262,2118,479,1.073,-.082,.043,.025),(289,2127,463,1.135,.023,.018,-.009),
                 (325,2115,484,1.42,.019,-.018,-.006),(339,2110,483,1.41,-.008,.007,.003),
                 (375,2148,476,1.021,.069,-.031,-.02))
    c.camera(x,y,k,u,v,r,.0057)
    # Retain the actual A1:C13 selection and chart menu press. The first
    # hand leaves the data before the second picks up the finished plot.
    f=path(t,(0,4),(44,103),(70,159),(91,229),(129,309),(261,431))[0]
    if t<291:
        with c.place(0,0,alpha=ramp(t,-6,5)):book(c,f)
    if t>46:
        with c.place(1334,-30,alpha=ramp(t,46,83)):
            c.layer(asset(c,canvas),816,506,1632,1012,r=23,shadow=55,gloss=.03)
            c.layer(asset(c,art,2,False),781,518,1104,621,shadow=12)
            if t>=262:c.layer(asset(c,art,2),110.5,502,157,88,r=3)
    if t>=66:
        a=ramp(t,68,84)
        pos=arc(t,196,262,(763,506),(2115,488),102)
        travel=window(t,186,210,238,262)
        scale=(.731+.077*a)*mix(1.,1/.808,ease(t,206,262))*(1.+.026*travel)
        with c.place(*pos,scale,.046*travel,lift=49*travel,alpha=a):
            c.box(0,0,1104,621,"#f8fbff",shadow=(32+17*travel)*(1.-ramp(t,246,262)))
            trace(c,t)
            # Park the label between the two numbers by the start of the
            # +410 reveal. The click remains on the original music beat.
            u,v=arc(t,141,176,(494,215),(-26,-194),134)
            # Grip the gap between the two numbers, leaving both of them
            # unobstructed throughout both the drag and the final reveal.
            c.pointer(u,v,2.56,"slides",hit=(t-194)/60,a=window(t,138,161,265,281))
    if 168<t<295:
        c.camera()
        a=window(t,169,188,273,294)
        with c.place(960,968+49*(1.-a),alpha=a):
            c.glass(0,0,966,111,r=55,thickness=13,dye=.84,shadow=38)
            c.text(0,0,c.L("把 Excel 图表放进 PPT。","From Excel to PowerPoint."),51,BLACK,662)


def roster():
    roles=("notes","grade","slides","plot","data","cover","light","video","wave","guide")
    center={(0,0):"film",(-1,0):"slides",(1,0):"light",(0,-1):"notes",
            (-1,-1):"data",(1,-1):"video",(0,1):"wave",(-1,1):"plot",(1,1):"cover"}
    for j,(z,x,y,b,_,phase) in enumerate(STUDIO):
        a,d=round(x/1023),round(y/710)
        role=center.get((a,d),roles[(3*j+abs(a)+abs(d))%len(roles)])
        yield (0. if role=="slides" and (a,d)==(-1,0) else z,x,y,b,role,phase)


FLOOR=tuple(roster())
FLOOR_ANGLE=next(a for _,x,y,a,_,_ in FLOOR if x==-1023 and y==0)
LABELS={"notes":"notes","grade":"curve","slides":"slides","plot":"data","data":"check",
        "cover":"light","light":"light","video":"film","wave":"mix","guide":"copy","film":"film"}


def work(c,t,role,ph):
    if role=="film":
        c.glass(0,0,954,564,r=35,thickness=14,dye=.62,shadow=52)
        c.layer(iris(c,play(c)),0,0,912,513,r=18)
        c.box(0,177,801,6,"#c9d3e8",r=3)
        f=ramp(t,40,221)
        c.box(-400+395*f,177,791*f,6,BLUE,r=3)
        c.dot(-395+790*f,177,10,BLUE)
        c.dot(0,0,50,"white",shadow=12,a=.88)
        c.icon("play",5,0,44,BLUE)
        return
    if role=="wave":
        with c.place(0,0,.82):
            c.glass(0,0,1040,686,r=39,dye=.76,shadow=51)
            c.text(-429,-255,c.L("会议录音.wav","Meeting.wav"),38,BLACK,666,"l")
            c.layer(asset(c,envelope,True),0,0,900)
            k=(t*.004+ph)%1
            c.layer(asset(c,envelope),0,0,900,wipe=k)
            c.line(-450+900*k,-174,-450+900*k,174,BLUE,3)
            c.text(0,246,BRIEF[c.lang]["recording"],34,BLACK,587,maxw=866)
        return
    if role=="video":
        c.layer(take([0,30,62,99][int(ph*2)%4],c.proof),0,0,912,r=26,shadow=52)
        c.line(-330,171,330,171,"#ffffff",4)
        c.dot(-278+493*ramp(t+ph*9,28,228),171,16,BLUE)
        return
    if role=="slides":
        c.layer(asset(c,complete),0,0,930,r=14,shadow=57)
        c.box(-20,7,629,354,BLUE,stroke=1.8,a=.72*window(t,0,16,37,56))
        return
    defs={"plot":(art,2),"data":(spreadsheet,),"cover":(art,0),
          "notes":(script,),"grade":(art,3),"light":(lightplot,),"guide":(guide,)}
    tex=asset(c,*defs[role])
    w=min(913,608*tex.width/tex.height)
    c.layer(tex,0,0,w,r=19,shadow=45,gloss=.094)
    if role=="light":
        for i in range(9):
            y=57+99*sin(.049*t+i*.73+ph)
            c.box(-388+97*i,y,44,26,"white",shadow=6,r=6)
            c.line(-397+97*i,y,-378+97*i,y,BLUE,3)
    if role=="notes":
        c.box(0,-172+81*int((t*.025+ph)%6),871,74,PURPLE,a=.105,r=8)
    if role=="plot":
        c.dot(346,65-183,18,PURPLE,stroke=2,a=.59+.4*sin(.063*t+ph))
    if role=="data":
        x=-272+114*((int(t*.017+ph))%3)
        c.box(x,12,105,399,TEAL,a=.135)
        c.box(x,12,105,399,TEAL,stroke=3)
    if role=="guide":c.box(0,86+68*int((t*.022+ph)%3),752,55,BLUE,r=9,a=.09)


def play(c):
    # Settle for the operator's cue before playing the last half of the
    # recording at its native cadence. Use the same integer negative
    # throughout the entire shutter, even at the cut to the physical rig.
    return 65+max(0,min(38,c.index-(REEL["stage"]-39)))


def flight_plan():
    for j,(z,x,y,b,role,ph) in enumerate(FLOOR):
        d=hypot(x,y)
        if d>4867:continue
        for i in range(4 if d>900 else 7):
            f=17+3.8*i+ph*2.62+d*.0042
            yield f, f+58+d*.0068,i,ph,d,x,y,z,role


HANDS=tuple(flight_plan())


def burst(c,t):
    # Start on the operator's finished slide. Cut to the same physical
    # layout at a slightly wider field of view, then release all operators.
    x,y,k,u,v,b=path(t,(0,-1023,0,1.792,.069,-.031,-.02-FLOOR_ANGLE),
                 (33,-769,-151,1.117,.158,.061,.046),
                 (67,-330,-114,.754,-.071,-.104,-.039),
                 (116,4,9,.307,-.124,-.139,-.054),(151,21,13,.277,.035,-.051,.02),
                 (174,9,31,.327,.108,.017,.045),(192,0,38,.587,.114,.03,.025),
                 (212,0,5,1.58,.038,.012,.007),(226,0,0,2.112,0.,0.,0.))
    c.start(base="#a5c8fa",still=.48,shine=.7,scale=1.21,soft=4.)
    c.camera(x,y,k,u,v,b,.004*(1-ramp(t,168,213)),lens=5200)
    for height,x0,y0,a,role,ph in FLOOR:
        if abs(x0-x)>1440/k+653 or abs(y0-y)>923/k+544:continue
        with c.place(x0,y0,angle=a,lift=height):
            work(c,t,role,ph)
    for start,end,i,ph,d,tx,ty,z,role in HANDS:
        q=ph+i*1.611
        alpha=window(t,start,start+8,158+ph*2.3,186+ph*2)
        if alpha<.001:continue
        f=ease(t,start,end)
        bend=4*f*(1-f)
        ox,oy=-853,-45
        ax=tx+267*cos(q+.83*sin(.046*t+q))
        ay=ty+175*sin(q+.75*cos(.053*t+ph))
        x0=mix(ox,ax,f)-(ay-oy)*bend*.36*cos(q*1.12)
        y0=mix(oy,ay,f)+(ax-ox)*bend*.295*cos(q*1.12)
        if abs(x0-x)>1420/k+381 or abs(y0-y)>864/k+388:continue
        key=LABELS[role] if i==0 else ("fx","web","curve","mix","level","notes","data","grain","score")[(int(7*ph)+3*i)%9]
        size=(4.25+bend*2.6)*(1.+.21*sin(q)+.37*(i==0))*(.31+.69*ramp(f,0,.44))
        named=ramp(f,.64,.94) if i==0 and d<3314 else 0.
        with c.place(x0,y0,lift=mix(96,z,f)+437*bend):
            c.pointer(0,0,size,key,hit=(t-end)/60,badge=False,a=alpha*(1.-named))
            if named:c.pointer(0,0,size,key,hit=(t-end)/60,a=alpha*named)
    u,v=arc(t,105,187,(-853,-45),(2,0),213)
    c.pointer(u,v,4.5-2.28*ramp(t,151,188),hit=(t-187)/60,a=window(t,8,23,192,216))
    if t>188:
        a=ramp(t,187,214)
        c.layer(iris(c,play(c)),0,0,912,513,a=a)


def stage(c,t):
    # The filmed fan makes the jump onto a real perspective LED plane.
    # The same texture is used by the direct ray and the floor reflection.
    c.start()
    if "stage" not in c.instructions:
        c.instructions["stage"]=c.full((HERE/"theatre.frag").read_text(encoding="utf-8"))
    p,mesh=c.instructions["stage"]
    p["clock"]=t/122,.38+.62*ramp(t,0,18)
    p["programme"]=0
    p["lettering"]=1
    p["signups"]=2
    p["showGraph"]=ramp(t,67,86)
    p["titles"]=ramp(t,4,16)
    iris(c,104+c.index-REEL["stage"]).use(0)
    asset(c,titles).use(1)
    asset(c,art,2).use(2)
    c.ctx.enable_only(gl.NOTHING)
    mesh.render(gl.TRIANGLES,vertices=3)
    c.again()
    # Only the metal-foil projector and the auditorium supply the light.
    if t<13:c.box(960,540,1920,1080,"#e3f6ff",a=.88*(1-ramp(t,-1,13)))
    if t>161:c.box(960,540,1920,1080,"#ffead9",a=.48*ease(t,161,176))


def show(c,name):
    return {"read":intake,"guide":protocols,"desk":relay,"burst":burst,
            "stage":stage}[name](c,c.n-REEL[name])
