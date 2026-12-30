"""Change the time in four places, keeping the independent venue cue.

Start and finish in the same invitation. The first pullback follows the
pointers to the other three documents. During the second push, keep both
the reminder lead and the demo delay visible next to their recalculated
times. All positions below are measured in each document, not in camera
space. This keeps selection, replacement and pointer contact together.
"""
from math import sin,pi
import numpy as np
from PIL import Image

from timeline import REEL,choose,arc,ramp,ease,mix,window
from paintroom import path
from arrival import asset,window_controls,OCEAN
from event import still
from schedule import BEFORE,AFTER
from paint import Page,BLACK,BLUE,TEAL,PURPLE,SUB,HAIR,gradient

# Start times differ by a few frames to expose the parallel hand-off. The
# calendar follows the same rule, with the relative events shown in detail.
UPDATE=(162,174,182,189)
RELATIVE={"start":189,"reminder":268,"demo":325}
VENUE=368
ORIGINS=((-477,-284),(477,-284),(-477,284),(477,284))
KEYS=("invite","web","slides","check")
HUES=("#b03159","#653bcc",BLUE,TEAL)
HEADS=(("邀请函","Invitation"),("报名页","Registration"),("开场幻灯片","Title slide"),
       ("发布会日程","Launch schedule"))


def chrome(lang,i):
    L=lambda z,e:choose(lang,z,e)
    p=Page(904,534,"#ffffff",3)
    p.box(0,0,904,53,["#fff3f7","#f3efff","#fff1e9","#e5f7f3"][i])
    p.icon(["mail","web","slides","calendar"][i],33,27,26,HUES[i])
    p.text(61,26,L(*HEADS[i]),24,BLACK,628)
    if i==1:
        p.box(277,9,395,35,"#ffffff",17)
        p.icon("lock",301,26,19,SUB)
        p.text(325,26,"events.example/launch",17,SUB,532,face="mono")
    if i==0:
        p.text(452,27,L("草稿","Draft"),18,SUB,537,"m")
    if i==3:
        p.text(451,27,L("主舞台","Main stage"),19,SUB,586,"m")
    window_controls(p,775,26)
    if i==1:
        p.text(50,101,"CyberHand",31,BLACK,680,"l","brand",track=-1.32)
        p.text(759,100,L("议程","Agenda"),20,BLACK,560,"r")
        p.icon("hamburger",827,100,25,SUB)
        p.line(42,145,863,145,HAIR)
        p.text(48,217,L("新品发布会","Product launch"),52,BLACK,659,track=-1.88)
        p.icon("clock",70,317,39,PURPLE)
        p.box(51,412,259,66,"#5335ca",34)
        p.text(161,445,L("立即报名","Register"),27,"white",615,"m")
        p.icon("arrow",265,446,26,"#fff")
        # Crop the photographed facets like a full-height website hero.
        p.fit(still(38),505,170,351,328,25,at=(.83,.45),crop=True)
    if i==2:
        p.box(0,53,904,481,"#ebedf3")
        p.box(0,53,108,481,"#f8fafc")
        for j,n in enumerate([149,32,78,104]):
            y=82+93*j
            if not j:p.box(9,y-5,90,55,None,4,"#c44e2a",2.25)
            p.fit(still(n),14,y,80,45,1)
            p.text(53,y+60,str(1+j),13,SUB,535,"m")
        p.fit(still(149),122,79,768,432)
        p.text(168,219,"CyberHand",55,BLACK,691,"l","brand",track=-2.96)
        p.text(171,284,L("新品发布会","Product launch"),42,BLUE,635,track=-1.27)
    if i==3:
        # The row labels and offsets belong to the event brief. They
        # remain stationary while the right column of actual times changes.
        for j,(s,rule,shade) in enumerate(zip(
                L(["入场","开场提醒","发布会开场","现场演示"],
                  ["Doors open","Reminder","Launch","Live demo"]),
                L(["场馆时间","提前 30 分钟","主舞台","开场后 5 分钟"],
                  ["Venue schedule","30 min before","Main stage","5 min after"]),
                [SUB,PURPLE,BLUE,TEAL])):
            y=120+115*j
            p.box(33,y-30,6,60,shade,3)
            p.text(61,y,s,34,BLACK,635,maxw=197)
            p.text(273,y,rule,26,shade,557,maxw=199)
            if j!=3:p.line(32,y+57,872,y+57,HAIR)
    return p


def frost(lang):
    # Transparent only over the photographic artwork. The actual text is
    # drawn at its final projected density and never resampled as a card.
    plate=gradient(3456,1944,[(0.,"#fafcff"),(1.,"#dde9ff")],True)
    alpha=np.interp(np.linspace(0,1,plate.width),[0,.2,.38,.5,.65,1.],
                    [251,245,228,163,2,0])
    plate.putalpha(Image.fromarray(np.uint8(alpha[None])).resize(plate.size))
    return plate


def field(c,t,i):
    # Replace a complete time with a complete time. Intermediate digits
    # could imply a nonsensical suggestion, particularly at the hour mark.
    x,y,size,mw=[(-386,121,96,392),(-336,51,75,374),(-281,110,58,340)][i]
    local=t-UPDATE[i]
    prior=BEFORE.display(c.lang,"start")
    after=AFTER.display(c.lang,"start")
    # Keep the same time string for every temporal sample at a cutover.
    # The pointer and the selection animation still move during exposure.
    changed=round(t)>=UPDATE[i]
    col=HUES[i] if changed else BLACK
    b=window(local,-39,-23,1,15)
    point=ease(local,-46,-24)
    width=[279,221,165][i]+(0 if c.zh else [98,89,88][i])
    c.box(x+width*.5,y,width+21,size*1.12,HUES[i],r=9,a=.183*b)
    c.text(x,y,after if changed else prior,size,col,660,"l",maxw=mw,track=-size*.042,d=5)
    if b:c.line(x-9+point*(width+20),y-size*.52,x-9+point*(width+20),y+size*.52,
                HUES[i],3.1,a=b)



def program(c,t):
    # Old and new times stay readable together during the close-up. The
    # door time never gets an edit animation. It only gets checked.
    for j,key in enumerate(["doors","reminder","start","demo"]):
        y=-147+115*j
        old=BEFORE.display(c.lang,key)
        new=AFTER.display(c.lang,key)
        if key=="doors":
            a=ease(t,VENUE-24,VENUE)
            c.text(400,y,old,44,BLACK,610,"r",maxw=197)
            c.icon("lock",99,y,26,TEAL,a=a)
            c.text(123,y,c.L("不变","Fixed"),26,TEAL,648,"l",a=a)
            continue
        color=[SUB,PURPLE,BLUE,TEAL][j]
        local=t-RELATIVE[key]
        shift=ease(local,-19,2)
        fresh=ramp(local,-2,11)
        highlight=window(local,-34,-15,29,58)
        c.box(304,y,213,74,color,r=14,a=.086*highlight)
        c.text(mix(400,137,shift),y,old,mix(44,28,shift),BLACK if shift<.5 else SUB,
               573,"r",maxw=mix(197,136,shift),a=1.-.21*shift)
        c.icon("arrow",169,y,26,color,a=shift)
        c.text(400,y+11*(1.-fresh),new,44,color,668,"r",maxw=197,a=fresh)
    # These three movements take place below the upper grid of four
    # cursors. At close range the physical tip touches the time it edits.
    for n,key,role,src in [(268,"reminder","web",(447,137)),
                           (325,"demo","slides",(148,307)),
                           (VENUE,"doors","check",(-385,-253))]:
        j={"doors":0,"reminder":1,"demo":3}[key]
        tx,ty=[(66,-146),(231,-13),(0,0),(222,215)][j]
        a=window(t,n-67,n-44,n+11,n+38)
        u,v=arc(t,n-54,n-12,src,(tx,ty),42)
        if a:c.pointer(u,v,2.08,role,badge=False,a=a,hit=(t-n+10)/60)


def panel(c,t,i):
    x,y=ORIGINS[i]
    opening=ease(t,40+5*i,93+6*i) if i else 1.
    if not opening:return
    finished=window(t,390+6*i,416+6*i,472,495)
    with c.place(x+81*(i%2*2-1)*(1.-opening),y+135*(1.-opening),angle=.095*(i-2)*(1-opening),
                 lift=-125*(1.-opening),alpha=opening):
        c.glass(0,0,926,556,r=36,thickness=11,dye=.43,shadow=47,frost=18)
        c.layer(asset(c,chrome,i),0,0,904,534,r=25)
        if i==0:
            # Land on frame 87 at exactly screen scale. The next picture
            # is frame 88 of the SAME Cycles dolly at full frame rate.
            frame=62+max(0,c.index-REEL["sync"]-499)
            size=mix(.621,1.,ease(t,469,520))
            c.layer(c.negative_frame("eight",frame),0,24,864,486,r=14*(1-ease(t,476,515)),
                    uv=(0.,.106*(1.-size),size,size))
            a=1.-ramp(t,475,505)
            with c.place(0,0,alpha=a):
                c.layer(asset(c,frost),0,24,864,486,r=14)
                c.text(-385,-113,"CyberHand",64,BLACK,685,"l","brand",track=-3.34,d=5)
                c.text(-384,-37,c.L("新品发布会","Product launch"),43,BLUE,618,"l",d=5)
                c.line(-384,25,-46,25,"#a3badd",1.4)
                field(c,t,0)
        elif i==3:
            program(c,t)
        else:field(c,t,i)
        if finished:
            c.dot(241,-240,25,"white",shadow=8,a=finished)
            c.dot(241,-240,20.5,HUES[i],a=finished)
            c.icon("check",241,-240,23,"white",a=finished)


def operators(c,t):
    # Four labeled leads touch four documents on overlapping beats. Eight
    # smaller pointers fan out to the toolbar and text in their own pane.
    for i,(x,y) in enumerate(ORIGINS):
        for j in (1,2,0):
            delay=6*i+7*j
            s=t-delay
            alpha=window(s,68,87,178-4*i,209-4*i)
            if not alpha:continue
            u,v=[(-91,141),(-96,61),(-91,115),(274,89)][i]
            if not c.zh and i<3:u+=83
            if j:
                u,v=([(172,-204),(362,-168),(-232,-74),(-367,95)] if j==1 else
                     [(112,186),(245,111),(286,-112),(-219,-32)])[i]
            settle=126+4*i+12*j
            ax,ay=arc(s,73,settle,(0.,0.),(x+u,y+v),81*(j-1)-44*(i%2))
            if not j:
                shift=ease(s,settle,166)
                ax+=32*shift
                ay+=16*shift
            size=(2.65 if not j else 1.98)*(1.+.52*sin(pi*ramp(s,69,settle)))
            name=ramp(s,settle-18,settle-3) if not j else 0.
            key=KEYS[(i+j)%4]
            c.pointer(ax,ay,size,key,badge=False,hit=(s-settle)/60,a=alpha*(1.-name))
            if name:c.pointer(ax,ay,size,key,hit=(s-settle)/60,a=alpha*name)


def parallel(c,t):
    c.start(still=.41,soft=4.2,scale=1.22,shine=.66)
    x,y,k,u,v,r=path(t,(0,-694,-232,2.257,-.098,.037,-.047),
                 (32,-616,-238,1.845,.057,-.036,.016),(68,-285,-138,1.19,.11,.051,.039),
                 (103,-1,-69,.783,.032,-.037,.011),
                 (140,6,-83,.764,-.055,.024,-.018),
                 (201,8,-68,.812,.026,.018,.005),
                 (226,264,146,1.178,.081,.046,.029),
                 (252,501,248,1.731,.056,.027,.018),
                 (291,527,274,1.83,-.03,-.017,-.01),
                 (330,510,328,1.771,-.060,.028,-.015),
                 (376,478,234,1.637,.033,.032,.013),
                 (414,2,-71,.796,-.056,-.046,-.018),
                 (453,-9,-73,.786,.04,.018,.013),
                 (478,-247,-121,1.047,.109,.053,.031),
                 (505,-469,-259,2.027,.027,.006,.003),
                 (522,-477,-260,1920/864,0,0,0))
    c.camera(x,y,k,u,v,r,.006*(1-ramp(t,478,511)))
    for i in (3,2,1,0):
        if i and t>503:continue
        panel(c,t,i)
    operators(c,t)
    c.camera()
    a=window(t,94,109,195,210)+window(t,406,418,453,468)
    if a:
        with c.place(996,77-38*(1.-a),alpha=a):
            c.text(c.L(-234,-288),0,c.L("开场","Launch"),43,BLACK,652,"r")
            c.text(-38,0,BEFORE.display(c.lang,"start"),57,SUB,567,"r")
            c.icon("arrow",21,0,42,BLUE)
            c.text(86,0,AFTER.display(c.lang,"start"),69,BLUE,682,"l",stops=OCEAN)
