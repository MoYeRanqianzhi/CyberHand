"""Continuous pull-back from the opening film into the edit workstation.

Program monitor coordinates are transformed exactly once into workspace
coordinates. Clip times, the monitor, timeline ruler, meter and cursor
contacts are all measured in source frames. The painter never substitutes
a poster for a moving shot.
"""
from math import sin, cos, pi
from continuity import REEL, choose, ramp, ease, clamp, mix, arc, key, window, site
from paint import BLACK, BLUE, PURPLE
from arrival import asset, SPECTRUM
from sheets import slide_back,slide_print
from console import (W,H,VX,VY,VW,VH,X0,SPEED,TITLE_IN,WHITE,BRIGHT,BAR,MID,
                     DARK,EDGE,LIT,REDLINE,MINT,AMBER,ROW,HEIGHT,tc,time_text,
                     console,filmstrip,waveform,stereo_envelope)


def title(c,frame,correct,alpha=1.):
    """Opening super from the actual V3 strip. Text placement is fixed
    in film coordinates, and it is independently localized on both edits.
    """
    a=ramp(frame,TITLE_IN,TITLE_IN+54)
    if a<.001 or alpha<.001:return
    with c.place(129,517+(1-a)*81,alpha=a*alpha):
        c.text(0,-125,"CyberHand",76,BLACK,682,"l",face="brand")
        c.text(4,-17,c.L("新品发布会","Product launch"),65,BLACK,617,"l")
        c.text(5,161,c.L("周五晚","Friday"),43,BLACK,540,"l")
        c.line(184,138,184,182,"#819bc3",2.1)
        c.text(226,158,time_text(c.lang,correct),110,BLUE,660,"l",stops=SPECTRUM)


def programme(c,frame,correct,alpha=1.):
    c.layer(c.negative_frame("eight",frame),960,540,1920,1080)
    title(c,frame,correct,alpha)


def timecode(c,q,gap):
    stamp=tc(round(q+gap))
    c.text(578,821,stamp,21,LIT,560,"l","mono")
    c.text(31,953,stamp,21,LIT,625,"l","mono")
    c.text(262,888,stamp,20,LIT,550,"l","mono")


def chip(c,x,w,row,color,label,*,selected=0.,icon=None,strip=None,alpha=1.):
    y=ROW[row]
    h=HEIGHT[row]
    if w<2:return
    with c.place(x,y,alpha=alpha):
        c.box(w*.5,h*.5,w-1,h,color,r=5)
        if strip:
            # Trim the waveform against the inspector lane instead of
            # changing its time scale when the clip is slipped to the left.
            full_w=525*SPEED
            if row==2:
                c.layer(strip,w*.5,h-31.5,w-3,58,r=2)
            else:
                c.layer(strip,w*.5,h*.5+12,w-3,h-29,r=2,uv=(0,0,w/full_w,1))
        if w>78:
            at=24 if row==0 else 14
            if icon:c.icon(icon,19,at,19,"#eafaff")
            if label:c.text(39 if icon else 15,at,label,18,WHITE,526,"l",maxw=w-(55 if icon else 25))
        if selected:
            c.box(w*.5,h*.5,w,h,MINT,r=5,stroke=3,a=selected)
            for x1 in [6,w-6]:c.box(x1,h*.5,5,h*.55,"#ffffff",r=2,a=selected)


def timeline(c,t,q,gap,done):
    x=X0+SPEED*gap
    end=x+338*SPEED
    head=x+SPEED*q
    # The selected gap collapses on a ripple edit. All picture layers
    # and the playhead follow the same origin. The two sound strips are
    # then aligned separately to frame zero.
    if gap>.5:
        w=x-X0-2
        for y,h in zip(ROW[1:3],HEIGHT[1:3]):
            c.box(X0+w*.5,y+h*.5,w,h,"#485260",r=4)
            c.box(X0+w*.5,y+h*.5,w,h,AMBER,r=4,stroke=3,a=window(t,91,120,159,198))
        if w>83:c.text(X0+w*.5,ROW[2]+44,f"{round(gap)} f",21,WHITE,600,"c","mono")
    chip(c,x,338*SPEED,2,"#315e9b",c.L("开场片   ·   折光","Opener   ·   Glass"),
         selected=window(t,144,164,205,247),icon="movie",strip=asset(c,filmstrip))
    chip(c,end,125*SPEED,2,"#433791",c.L("报名人数","Signups"),icon="picture")
    for i in range(4):
        c.layer(asset(c,slide_print),end+(i+.5)*125*SPEED/4,ROW[2]+58,125*SPEED/4-2,59)
    tail=end+125*SPEED
    w=min(2251-tail,135*SPEED)
    if w>4:
        chip(c,tail,w,2,"#2b5889",c.L("演示","Demo"),icon="slides")
        for i in range(3):
            c.layer(asset(c,slide_back,1),tail+(i+.5)*w/3,ROW[2]+58,w/3-2,59)
    sx=x+TITLE_IN*SPEED
    chip(c,sx,end-sx,0,"#9b467c",c.L("周五晚    ","Friday    ")+time_text(c.lang,done),
         selected=window(t,210,237,455,489),icon="text")
    chip(c,end,85*SPEED,0,"#885084",c.L("直播","Live"),icon="text")
    for i,(offset,length,label) in enumerate([(1,88,c.L("灯光","Light")),(112,71,c.L("折射","Refraction")),
                                            (195,130,c.L("标题动画","Title motion")),(353,87,c.L("计数","Counter"))]):
        start=x+offset*SPEED
        w=length*SPEED
        chip(c,start,w,1,"#375678" if i%2 else "#425591",label,icon="sliders",
             selected=window(t,182,224,275,298) if i==1 else 0.)
        # Keyframe envelope for each opacity ramp.
        pts=[(start+12,ROW[1]+51),(start+.36*w,ROW[1]+38),(start+w-41,ROW[1]+38),(start+w-10,ROW[1]+52)]
        for a,b in zip(pts,pts[1:]):c.line(*a,*b,LIT,1.25)
        for u,v in pts:c.box(u,v,5,5,LIT,rot=.7854)
    for i,dx in enumerate([199*(1-ease(t,215,298)),112*(1-ease(t,174,250))]):
        start=X0+dx
        w=min(525*SPEED,2250-start)
        chip(c,start,w,3+i,["#196252","#194965"][i],
             c.L(["开场曲    ·    48 kHz","音效    ·    48 kHz"],["Opening score    ·    48 kHz","Sound design    ·    48 kHz"])[i],
             icon="wave",selected=window(t,192-i*26,209-i*26,306-i*35,324-i*35),strip=asset(c,waveform,i))
        y=ROW[3+i]+37
        c.line(start+3,y+11,start+39,y,"#c1f6ef",1.5)
        c.line(start+39,y,start+w-64,y,"#c1f6ef",1.5)
        c.line(start+w-64,y,start+w-5,y+16,"#c1f6ef",1.5)
    # A single red index for the whole composition, including audio.
    c.line(head,967,head,1414,REDLINE,2.3)
    c.box(head,959,22,19,REDLINE,r=3)
    c.box(head,965,14,14,REDLINE,rot=.785)
    c.line(end,971,end,1412,"#c4faff",1,a=.27)
    for i,value in enumerate(stereo_envelope(0)[int(q)*4]):
        v=min(385,392*value**.51)*window(t,512,534,710,744)
        if v<1:continue
        c.box(2343+i*29,1369-v/2,20,v,"#36cf8a",r=2)
        c.line(2334+i*29,1360-v,2351+i*29,1360-v,AMBER,2)


def edit_hands(c,t,gap,q):
    # Input contacts in order. Keep each release attached to its moving clip.
    x=X0+SPEED*gap
    cl=x+TITLE_IN*SPEED
    if 32<t<324:
        u,v=arc(t,40,121,(933,781),(361,1177),121)
        if t>121:u,v=x-9,1177
        c.pointer(u,v,2.21,"film",hit=(t-141)/60,a=window(t,32,71,206,248))
    if 117<t<353:
        u,v=arc(t,133,208,(928,1437),(726,1274),48)
        c.pointer(u-199*ease(t,215,298),v,2.36,"mix",hit=(t-210)/60,a=window(t,123,153,304,345))
        u,v=arc(t,116,169,(906,1256),(1279,1371),-27)
        c.pointer(u-112*ease(t,174,250),v,1.76,"light",badge=False,a=window(t,117,152,261,300))
        u,v=arc(t,155,254,(480,948),(843,1087),-73)
        c.pointer(u,v,1.94,"slides",badge=False,a=window(t,135,169,256,284))
        u,v=arc(t,160,212,(1596,1422),(1634,1177),55)
        c.pointer(u,v,1.89,"data",a=window(t,160,206,278,317))
    if 132<t<499:
        u,v=arc(t,145,221,(1557,695),(1327,1018),37)
        if t>256:u,v=arc(t,256,351,(1327,1018),(2059,325),91)
        if t>390:u,v=arc(t,393,453,(2059,325),(2231,374),17)
        c.pointer(u,v,2.12,"copy",hit=(t-(351 if t>=351 else 221))/60,a=window(t,136,168,440,485))
    if t>424:
        u,v=arc(t,423,493,(1750,769),(1480,961),-33)
        if 493<t<=532:u,v=x+q*SPEED,960
        if t>532:u,v=arc(t,532,560,(x+164*SPEED,960),(1215,820),52)
        c.pointer(u,v,2.02,"film",hit=(t-560)/60,a=window(t,426,460,583,628))


def edit(c):
    c.start(base="#141922",shine=0)
    if c.index<REEL["edit"]:
        programme(c,c.index-REEL["intro"],False)
        return
    t=c.n-REEL["edit"]
    # The pull-out begins with the exact inverse monitor placement. The
    # after image and the final frame before it occupy the same pixels.
    x,y,z,yaw,pitch,roll=key(t,
        (0,VX,VY,1920/VW,0,0,0),(99,1166,710,.745,-.052,.021,-.017),
        (172,830,1074,1.066,-.19,-.118,.081),(243,833,1148,1.315,-.089,-.123,.068),
        (275,991,1118,1.218,.073,-.081,.039),(351,1464,470,1.033,.053,.037,-.022),
        (433,1464,470,1.027,.061,.043,-.021),(494,1203,708,.771,-.042,-.058,-.011),
        (546,1208,694,.746,-.066,-.036,-.013),(624,1204,565,1.006,.049,.039,.015),
        (706,VX,VY,1920/VW,0,0,0))
    c.camera(x,y,z,yaw,pitch,roll,.032*(1-ramp(t,577,702)))
    gap=42*(1-ease(t,143,196))
    q=round(mix(337,164,ease(c.index-REEL["edit"],493,532)))
    if t>=560:q=min(337,164+max(0,c.index-REEL["edit"]-560))
    # A replacement in the editor is atomic, even with a moving shutter.
    done=c.index>=REEL["edit"]+394
    if t<707:
        c.layer(asset(c,console),W*.5,H*.5,W,H,r=7,shadow=56)
        timeline(c,t,q,gap,done)
        timecode(c,q,gap)
        c.box(2144.5,294.5,465,125,LIT,r=6,stroke=2.6,a=window(t,313,337,434,473))
        choice=window(t,340,358,387,395)
        c.box(1998,324,126,44,"#38598f",r=2,a=choice)
        c.text(1935,322,time_text(c.lang,done),34,WHITE,619,"l")
        if 393<t<433:c.box(c.L(2025,2010),321,2,34,LIT,a=.91)
        if 560<t<732:
            c.box(VX,821,34,38,"#111419")
            c.icon("pause",VX,821,26,WHITE)
    with c.place(VX,VY,VW/1920,origin=(960,540)):
        programme(c,q,done,1-ease(t,739,782))
    edit_hands(c,t,gap,q)
