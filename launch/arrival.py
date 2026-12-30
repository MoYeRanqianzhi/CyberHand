"""A new time for Friday. One invitation, one native instruction.

Everything outside the Harness plate is event stationery or dramatic
reconstruction. Even when filming a tight macro, the event time uses
its own freshly sampled glyphs. The selection tracks the same ink later
in the collaboration scene.
"""
from math import sin, cos, pi
import numpy as np
from PIL import Image

from continuity import (REEL, EDITOR, CACHE, ROOT, choose, ease, ramp, key,
                        clamp, arc, window, mix, site, FPS)
from paint import (Page, BLUE, SUB, MUTED, TEAL, BLACK, MILK, COLD, RED,
                   HAIR, GOLD, PURPLE, photo, gradient, metrics)

SPECTRUM=((0.,"#11438b"),(.38,"#1764c3"),(.72,"#3c4ecd"),(1.,"#6a3bb9"))
OCEAN=((0.,"#046897"),(.55,"#1659c2"),(1.,"#5738bf"))


def asset(c,fn,*args):
    # A recipe for each piece of stationery, shared across passes. This
    # returns a texture for immediate use, never a retained GL handle.
    return c.lib.get((fn.__name__,c.lang)+args,lambda:fn(c.lang,*args))


def caption(p,lang,x,y,zh,en,pt,*args,**kw):
    return p.text(x,y,choose(lang,zh,en),pt,*args,**kw)


def window_controls(p,x,y,dark=False):
    for i,ico in enumerate(["minus","grid","x"]):
        u=x+i*48
        col="#bbccdb" if dark else "#485266"
        if i==1:
            p.box(u-5,y-5,10,10,None,1,col,1.2)
        else:
            p.icon(ico,u,y,16,col)


def dial(p,x,y,k=1.):
    from math import tau
    for i in range(24):
        a=i*tau/24
        col=["#016698","#1964cc","#2346b5","#613ba7"][i//6]
        p.line(x+cos(a)*13*k,y+sin(a)*13*k,x+cos(a)*22*k,y+sin(a)*22*k,col,3*k)


def stationery(lang):
    """The mail composer surrounds a designed, editable event invite."""
    L=lambda a,b:choose(lang,a,b)
    p=Page(1400,968,"#ffffff",3)
    p.box(0,0,1400,55,"#edf3fd")
    p.icon("mail",36,28,24,BLUE)
    p.text(61,28,L("新邮件","New message"),19,BLACK,610)
    p.text(700,28,L("已保存到草稿箱","Saved to Drafts"),16,SUB,460,"m")
    window_controls(p,1276,27)
    p.box(0,55,1400,66,"#fafdff")
    p.box(38,68,118,39,"#175cca",8)
    p.icon("penpoint",58,87,20,"#ffffff")
    p.text(103,87,L("发送","Send"),18,"#ffffff",560,"m")
    p.line(178,74,178,100,HAIR)
    x=195
    for name,z,e in [("file","附件","Attach"),("picture","图片","Pictures"),
                     ("text","格式","Format"),("calendar","会议","Meeting"),("more","","")]:
        p.icon(name,x+15,87,21,SUB)
        w=p.text(x+36,87,L(z,e),18,BLACK,470)
        x+=w+68
    for i,name in enumerate([L("收件人","To"),L("主题","Subject")]):
        y=150+i*54
        p.text(43,y,name,18,SUB,490)
        p.line(38,y+27,1362,y+27,HAIR,.8)
    p.box(159,133,220,34,"#ecf2fa",19)
    p.icon("grid",179,150,16,BLUE)
    p.text(201,150,L("发布会受邀嘉宾","Launch guest list"),17,BLACK)
    p.icon("x",359,150,14,SUB)
    p.text(161,204,L("邀请函  |  CyberHand 新品发布会","Invitation  |  CyberHand product launch"),22,BLACK,610)
    p.text(43,936,L("草稿","Draft"),17,MUTED)
    p.text(1360,936,"100%",16,MUTED,500,"r")
    p.line(0,906,1400,906,HAIR,.8)
    return p


def invite_art(lang):
    p=Page(1240,610,"#e4eeff",3)
    p.fit(photo(62),0,0,1240,610,at=(1,.6),crop=True)
    # The art is cropped from the same take as the opening film. Its
    # left-hand field is semi-opaque paper for the actual title and time.
    alpha=Image.fromarray(np.uint8(np.interp(np.linspace(0,1,p.im.width),
        [0,.18,.27,.45,.59,.69,1],[253,250,246,216,68,0,0]))[None]).resize(p.im.size)
    panel=gradient(*p.im.size,[(0,"#f8fbff"),(.8,"#deecff"),(1,"#f4f5fd")],True)
    p.im.paste(panel,(0,0),alpha)
    dial(p,77,70,.9)
    caption(p,lang,112,70,"周五直播","Friday Live",24,BLUE,665)
    p.line(58,338,545,338,"#96b2da",1)
    p.line(189,379,189,414,"#7795bd",1)
    p.icon("web",75,545,22,BLUE)
    caption(p,lang,97,545,"线上直播","Live online",22,BLUE,520)
    p.icon("arrow",526,544,26,BLUE)
    return p


def invitation(c,correct=False,select=0.,small=False):
    c.layer(asset(c,stationery),700,484,1400,r=21,shadow=53,gloss=.08)
    with c.place(80,263):
        c.layer(asset(c,invite_art),620,305,1240,r=13)
        d=3 if small else 7
        c.text(58,189,"CyberHand",72,BLACK,675,"l","brand",track=-3.,d=d)
        c.text(58,272,c.L("新品发布会","Product launch"),55,BLACK,614,"l",track=-1.7,d=d)
        c.text(58,396,c.L("周五晚","Friday"),32,SUB,540,"l",d=d)
        text=c.L("20:00","8 PM") if correct else c.L("19:00","7 PM")
        if select>.001:
            w=c.L(251,218)*select
            c.box(215+w*.5,397,w,111,"#aacdfc",a=.86,r=3)
        c.text(226,396,text,96,weight=635,align="l",track=-4.,stops=SPECTRUM,d=3 if small else 7)


def keys(c,t):
    # A physical keycap appears outside the product for just one tap.
    # Refraction is computed against the moving background under the key.
    v=window(t,173,197,225,246)
    if v<.001:return
    down=window(t,195,205,215,226)
    with c.place(960,876+132*(1-v),.95+.05*v,alpha=v):
        for x,w,name in [(-76,144,"Alt"),(83,114,"X")]:
            with c.place(x,10*down,1-.05*down):
                c.box(0,14-down*8,w,102,"#93add5",r=23,a=.67,shadow=18)
                c.glass(0,0,w,102,r=23,thickness=11,dye=.59,shadow=8)
                c.text(0,0,name,44,weight=610)


def type_take(c,name,keycaps=False):
    first,count=EDITOR[name]
    t=c.n-first
    # Native source is sampled at the final UHD density at maximum zoom.
    # The label on the backdrop has no connection to the editor's chrome.
    enter=ramp(t,0,19)
    end=1-ramp(t,count-16,count)
    alpha=enter*end
    # Land at a 1:1 mapping before the first long phrase. Keep the
    # entire hold registered with the backdrop used by Harness itself.
    zoom=1.-.038*(1.-ease(t,0,25))
    c.start(still=1)
    c.camera(960,540+24*(1-enter)-30*(1-end),zoom)
    c.native(name,alpha=alpha)
    submit=dict(lead=302,review=192,fix=164,go=106,build=119)[name]
    u,v=arc(t,submit-min(64,.27*count),submit-5,(1726,783),(1576,558),21)
    mouse=ramp(t,submit-64,submit-37)*end
    c.pointer(u,v,2.88,hit=(t-submit)/60,a=mouse)
    if keycaps:
        c.camera()
        keys(c,c.n)


def brief(c):
    n=c.n
    if c.index>=EDITOR["lead"][0]:
        type_take(c,"lead",True)
        # Viewers encountering the name for the first time should know
        # what is about to happen before the individual tasks start.
        # This is an editorial super above the glass, outside the captured
        # product region. Clear it as the actual instruction completes.
        a=window(n,226,253,389,428)
        c.text(960,286+27*(1-a),c.L("让 AI 直接操作电脑。","Let AI use your computer."),
               c.L(74,81),BLACK,c.L(649,654),a=a,maxw=1490)
        return
    # Start in the invitation. Pull back just far enough to discover that
    # it is still a draft. Move the hand over the old time before the hotkey.
    t=n
    out=ease(t,179,225)
    x,y,z,yaw,pitch,roll=key(t,
        (-65,411,663,3.53,-.31,-.08,.097),
        (5,445,563,2.69,-.187,-.085,.058),
        (102,652,501,1.049,.079,-.032,-.026),
        (176,619,490,1.047,.053,-.04,-.024),
        (225,688,488,.71,-.04,.10,.025))
    c.start(still=1,soft=2.15*(1-out))
    c.camera(x,y,z,yaw,pitch,roll,.006*(1-out))
    with c.place(0,0,alpha=1-ramp(t,187,225)):
        invitation(c,select=ease(t,119,155))
        px,py=arc(t,57,116,(817,837),(298,672),92)
        px+=c.L(251,218)*ease(t,119,155)
        py+=8*ease(t,119,155)
        c.pointer(px,py,2.25,a=ramp(t,52,72))
    c.camera()
    keys(c,t)

from functools import lru_cache
import soundfile as sf
from continuity import read
INFO=read(ROOT/"launch"/"briefing.json")
SIGNUPS=INFO["signups"]


@lru_cache(2)
def meeting(lang):
    """Transient peaks of the bilingual timing guides, in file order."""
    samples,rate=sf.read(CACHE/"guides"/(lang+".wav"),dtype="float32")
    samples=np.abs(samples)
    peaks=np.array([block.max() for block in np.array_split(samples,212)])
    return len(samples)/rate,np.power(peaks/peaks.max(),.61)


def wave_ink(lang,dim=False):
    # A line per peak preserves the exact relationship between the play
    # position and the two source phrases. The edit suite uses the real mix.
    p=Page(904,320,d=4)
    dur,peaks=meeting(lang)
    for i,h in enumerate(peaks):
        x=(i+.5)*904/len(peaks)
        v=1+140*h
        col=("#9caec9" if dim else ["#1765d3","#185eb8","#3455d9","#6342c9","#824bb9"][i*5//len(peaks)])
        p.line(x,160-v,x,160+v,col,2.9)
    return p


def desk_list(lang):
    p=Page(546,672,"#f9fcff",3)
    L=lambda a,b:choose(lang,a,b)
    p.box(0,0,546,87,"#eef4fe")
    p.icon("folder",53,46,33,BLUE)
    p.text(86,45,L("发布会资料","Launch files"),30,BLACK,660)
    p.icon("search",484,45,26,SUB)
    p.line(0,87,546,87,"#cfddf1")
    p.text(40,124,L("名称","Name"),17,SUB)
    p.text(498,124,L("类型","Type"),17,SUB,470,"r")
    p.line(40,153,506,153)
    for idx,(icon,name,ext,color) in enumerate(zip(["picture","wave","movie","file","table"],
        L(["舞台灯光","会议录音","开场参考","发布规范","报名人数"],["Stage","Meeting","Opener","Launch guide","Signups"]),
        ["PNG","WAV","MP4","MD","CSV"],[PURPLE,BLUE,RED,GOLD,TEAL])):
        y=206+idx*92
        p.icon(icon,62,y,30,color,1.8)
        p.text(99,y,name,26,BLACK,555)
        p.text(499,y,ext,20,SUB,530,"r")
        if idx!=4:p.line(98,y+45,505,y+45,"#e3e9f4")
    return p


def spectrum(c,t):
    # The print palette comes from cold and warm facets of the same glass.
    # Swatches enter from their sample positions, then meet at one edge.
    for i,(col,(u,v)) in enumerate(zip(["#173aba","#368ded","#4dd5fb","#7950ee","#e786e7","#f9b890"],
                    [(641,455),(587,501),(496,569),(737,321),(630,192),(453,227)])):
        a=ramp(t,26+i*5,42+i*5)
        if a<.001:continue
        x,y=arc(t,29+i*5,82+i*5,(u,v),(200+i*119,643),37)
        c.dot(x,y,13+30*a,"white",a=a,shadow=18)
        c.dot(x,y,10+28*a,col,a=a,gloss=1.2)


def sheet(c,t,i):
    # The sheets are a film graphic. No pretend product tool panels or
    # fabricated model messages are placed over the Harness application.
    L=c.L
    label=L(["舞台灯光.png","会议录音.wav","开场参考.mp4"],["Stage.png","Meeting.wav","Opener.mp4"])[i]
    c.glass(500,350,1000,700,r=42,thickness=12,dye=.88,frost=20,shadow=54)
    c.icon(["picture","wave","movie"][i],60,53,33,[PURPLE,BLUE,RED][i])
    c.text(94,53,label,29,BLACK,610,"l")
    c.text(939,53,["3840 × 2160","22.05 kHz","60 fps"][i],21,SUB,520,"r")
    if i==0:
        c.layer(c.negative_frame("eight",62),500,363,912,513,r=14)
        spectrum(c,t)
    elif i==1:
        v=ramp(t,11,185)
        dur,_=meeting(c.lang)
        c.line(48,295,952,295,"#acbcd0")
        c.layer(asset(c,wave_ink,True),500,295,904)
        c.layer(asset(c,wave_ink),500,295,904,wipe=v)
        x=48+904*v
        c.line(x,127,x,454,"#153ea4",3)
        c.dot(x,128,7,BLUE)
        for j in range(int(dur)+1):
            a=48+904*j/dur
            c.line(a,452,a,461,MUTED,1.4)
            c.text(a,481,f"0:0{j}",17,SUB,face="mono")
        c.text(500,594,INFO[c.lang]["recording"],48,BLACK,590,maxw=891)
    else:
        # The source excerpt has already been photographed in Cycles. Use
        # an integer input frame so shutter substeps cannot change a cut.
        f=max(0,min(142,c.index-922))
        c.layer(c.negative_frame("eight",f),500,339,844,475,r=8)
        col=BLUE
        c.line(80,619,920,619,"#b3c6df",5)
        c.line(80,619,80+840*f/337.,619,col,5)
        c.dot(80+840*f/337.,619,8,col)
        c.text(80,658,f"00:00:{f//60:02}:{f%60:02}",21,SUB,510,"l","mono")
        c.icon("pause" if f>0 else "play",500,659,22,BLUE)
        c.text(912,658,"00:00:05:38",21,SUB,510,"r","mono")


def references(c):
    n=c.n
    t=n-REEL["files"]
    move=ease(t,99,164)+ease(t,306,372)
    cut=ramp(t,453,512)
    c.start(still=1-.29*cut,scale=mix(1+.077*sin(t*.009)**2,1.14,cut),soft=3.5+.5*cut)
    x,y,z,yaw,pitch,roll=key(t,(-9,940,568,.918,-.28,.11,-.067),
                    (88,958,533,.994,-.08,.034,-.018),
                    (193,1130,549,1.145,.045,-.039,.013),
                    (322,1211,565,1.199,.086,-.03,.006),
                    (401,1010,552,1.016,-.087,.05,-.027),
                    (485,963,533,1.008,-.07,.04,-.018),
                    (527,875,591,.924,.19,-.06,.029))
    c.camera(x,y,z,yaw,pitch,roll,.012)
    a=ramp(t,-1,26)*(1-ramp(t,485,512))
    with c.place(145-213*(1-a),210,alpha=a):
        c.layer(asset(c,desk_list),273,336,546,r=28,shadow=61,gloss=.23)
        y=206+92*move
        c.box(273,y,510,79,"#276bf1",a=.135,r=14)
        c.box(23,y,6,51,"#1659d5",r=3)
        px=327+49*sin(.019*t)
        c.pointer(px,y+14,2.12)
    # The file name and actual extracted information stay together when
    # orbiting the source. The /read mark is an editorial tool caption.
    label=a*(1-window(t,94,136,343,400))
    c.text(152,147,"CyberHand",47,BLACK,680,"l","brand",a=label)
    c.text(435,147,"/ read",43,BLUE,560,"l","mono",a=label)
    for i,start in enumerate([563,693,900]):
        rel=i-move
        if abs(rel)>.92:continue
        a2=a*(1-ramp(abs(rel),.28,.89))
        with c.place(1261+233*(1-a),536+rel*877,1-.152*abs(rel),
                     .017*rel,lift=42-160*abs(rel),alpha=a2,origin=(500,350)):
            sheet(c,n-start,i)
    sub=(round(move),abs(move-round(move)))
    l=sub[0]
    message=c.L(["从图片取色","从录音确认时间","在第一拍切入"],
                ["Sample the colors","Check the start time","Cut on the first beat"])[l]
    at=a*(1-ramp(sub[1],.017,.094))
    c.text(1262,953,message,47,BLACK,640,a=at)


def guidelines(lang):
    p=Page(846,649,"#ffffff",3)
    L=lambda x,y:choose(lang,x,y)
    p.box(0,0,846,98,"#f3f6fc")
    p.icon("file",55,50,34,"#486fc2")
    p.text(91,50,"launch / SKILL.md",30,BLACK,615,face="mono")
    p.icon("more",789,50,28,SUB)
    p.line(0,98,846,98)
    for i,s in enumerate(["---","name: launch","description: "+INFO[lang]["description"],"---"]):
        p.text(57,153+45*i,s,26,BLUE if i in [1,2] else MUTED,485,face="zh" if i==2 and lang=="zh" else "mono")
    p.text(57,366,L("发布前","Before going live"),42,BLACK,680)
    for i,s in enumerate(INFO[lang]["instructions"]):
        y=450+64*i
        p.dot(76,y,5,BLUE)
        p.text(105,y,s,32,BLACK,505,maxw=697)
    return p


def requests(lang):
    p=Page(776,647,"#f5fbff",3)
    L=lambda z,e:choose(lang,z,e)
    p.box(0,0,776,97,"#e3f5f2")
    p.icon("table",54,50,32,TEAL)
    p.text(94,50,"events / signups",31,"#084e48",630,face="mono")
    p.icon("more",716,50,28,TEAL)
    p.text(54,173,L("发布会报名人数","Launch signups"),38,BLACK,660)
    p.text(54,285,f"{SIGNUPS[-1]:,}",109,TEAL,630,track=-4.8)
    for j,s in enumerate([L("时间","Time"),L("新增","New"),L("累计","Total")]):
        p.text([56,405,712][j],390,s,23,SUB,550,"r" if j else "l")
    p.line(54,422,724,422,"#bacfde",1.5)
    for j,num in enumerate(SIGNUPS[-3:]):
        y=464+64*j
        for k,s in enumerate([str(15+j)+":00",f"+{num-SIGNUPS[-4+j]}",f"{num:,}"]):
            p.text([56,405,712][k],y,s,31,TEAL if k==2 else BLACK,580,"r" if k else "l")
    return p


def files(c):
    if c.index<1075:return references(c)
    t=c.n-1075
    b=ease(t,70,162)
    out=ease(t,233,276)
    c.start(still=.71-.33*out,soft=4,scale=1.14)
    c.camera(mix(612,1272,b)+57*out,548,mix(1.276,.997,ramp(t,13,114))+.23*b+.51*out,
             mix(-.14,.141,b),.048-.079*b,.029-.056*b,.009)
    for i,(fn,x,title,desc) in enumerate([(guidelines,522,"Skills",c.L("按项目规范做","Follow the project guide")),
             (requests,1413,"MCP",c.L("取回报名数据","Fetch the latest signups"))]):
        y=572+78*(1-ramp(t,-7+i*70,32+i*70))
        alt=b if i==0 else 1-b
        ink=BLUE if i==0 else TEAL
        with c.place(x,y,.973-.092*alt,-.012+.029*i,lift=-88*alt,
                     alpha=(1-ramp(t,242,275))*ramp(t,-1,23)):
            tex=asset(c,fn)
            w=tex.width/3
            c.glass(0,0,w+20,670,r=41,thickness=11,dye=.62,shadow=59)
            c.layer(tex,0,0,w,r=29,defocus=alt*2)
            c.text(-w*.5+9,-400,title,58,ink,662,"l",face="brand")
            c.text(w*.5-9,-396,desc,36,BLACK,601,"r",maxw=570)
            if i==0:
                c.box(-139,127,508,52,BLUE,a=.1*window(t,25,45,90,133),r=7)
            else:
                c.line(-321,7,-321+264*ease(t,147,192),7,TEAL,4,a=.68)
    x,y=arc(t,71,143,(687,683),(1529,574),-130)
    c.pointer(x,y,2.4,a=window(t,27,52,236,267))
