"""Photograph the completed local shopping comparison.

lamps.js ran once per language. The desktop browser viewport is exactly 1280×820
and is always mounted below that size in UHD. The close views use 7x
mobile captures. A signed-off price cannot come from a layout mockup.
"""
from functools import lru_cache
import csv
import json
import random
from math import sin,cos,pi
from hashlib import sha256

from timeline import (HERE,CACHE,REEL,read,choose,mix,clamp,arc,ease,ramp,window)
from paintroom import path
from shop.catalog import listing,expected,DAYS
from rooms import wallpaper
from paint import Page,BLACK,SUB,BLUE,TEAL,HAIR,metrics,word
from arrival import asset,SPECTRUM,OCEAN

COMMAND="cyberhand run --file lamps.js"
SITE=CACHE/(CACHE/"compare.txt").read_text().strip()
CLAIM="#0e54da"
GREEN="#006151"
WARM="#f6d9c6"


@lru_cache
def evidence(lang):
    source=read(SITE/"source.json")
    assert not source["layout"]
    assert source["files"]["lamps.js"]==sha256((HERE/"shop/lamps.js").read_bytes()).hexdigest()
    data=read(SITE/lang/"lamps.json")
    mobile=read(SITE/lang/"portraits.json")
    assert data["status"]==mobile["status"]=="ok"
    r=data["result"]
    assert r==expected(lang)
    with (SITE/lang/"quotes.csv").open(encoding="utf-8-sig",newline="") as f:
        rows=list(csv.reader(f))
    for q,m,row in zip(r["quotes"],mobile["result"],rows[1:],strict=True):
        assert q["sku"]==m["sku"]==row[0]
        assert q["name"]==m["model"]["text"]==row[1]
        assert m["dimensions"]==[390,844,7]
        assert [int(z) for z in row[2:6]]==[r["count"],q["unit"],q["shipping"],q["total"]]
        assert row[6]==DAYS[lang][q["day"]-1]==m["day"]["text"]
    return r,mobile["result"],rows


def store(c,light,soft=4.,scale=1.):
    with wallpaper(c,"buy"):
        c.start(base=WARM,shine=.28,still=light,scale=scale,soft=soft)


def code_sample(lang):
    # Real consecutive lines, kept in the same order and indentation as
    # the program. Punctuation and spaces come from the executed file.
    src=(HERE/"shop/lamps.js").read_text(encoding="utf-8").splitlines()
    i=next(j for j,line in enumerate(src) if "if (item.color" in line)
    j=next(j for j,line in enumerate(src) if "const total" in line)
    p=Page(1210,250,d=3)
    for z,line in enumerate(src[i:j+1]):
        y=z*39+27
        p.text(25,y,str(i+1+z),23,"#86736c",461,"l","mono")
        line=line[8:]
        p.text(108,y,line,31,BLACK,480,"l","mono")
        if line.startswith("if"):p.text(108,y,"if",31,"#92319e",620,"l","mono")
        if line.startswith("const"):p.text(108,y,"const",31,BLUE,620,"l","mono")
    return p


def run(c,t):
    r,_,_=evidence(c.lang)
    approach=ease(t,0,29)
    exit=ease(t,122,151)
    store(c,1.,1.15+3.5*approach,1.045+exit*.185)
    c.camera(960,544+exit*118,1.+.235*(1-approach)+exit*.43,
             -.21*(1.-approach)+.105*exit,.12*(1-approach),-.059*(1.-approach)+.053*exit,.004)
    c.text(960,165,c.L(f"一条命令，查完 {r['checked']} 个商品页。",
                   f"One command. {r['checked']} product pages."),c.L(83,88),BLACK,695,
                   a=ramp(t,0,14)*(1-exit),defocus=7*(1-approach))
    # The command is a working minimal invocation for the default local
    # port. The capture also passed a random port and isolated profile.
    intro=ramp(t,0,13)
    with c.place(960,571+129*(1-approach),.903+.097*approach,alpha=intro*(1-exit)):
        c.glass(0,0,1414,577,r=64,dye=.715,frost=35,thickness=21,shadow=54,col="#fffdfb")
        c.icon("shell",-623,-221,39,BLUE)
        c.text(-577,-221,"Terminal",31,BLACK,620,"l")
        c.text(615,-221,c.L("本地示例","Local demo"),28,SUB,546,"r")
        c.line(-639,-169,639,-169,"#e3d7d4",1.45)
        c.text(-618,-98,">",63,BLUE,612,"l","mono")
        visible=round(len(COMMAND)*ramp(t,3,58))
        left=-557
        # The camera trims the outer bearing of each ink mask. Include
        # the space at the END of the blue span so its advance survives.
        for phrase,col,weight in [(COMMAND[:14],CLAIM,690),(COMMAND[14:],BLACK,549)]:
            clip=phrase[:max(0,visible)]
            visible-=len(phrase)
            if not clip:break
            c.text(left,-104,clip,62,col,weight,"l","mono",track=0,d=5)
            left+=metrics(clip,62,weight,"mono",0,d=5)
        if t<83:c.box(left+8,-103,4.7,65,BLUE,r=2)
        c.box(0,93,1303,278,"#ffffff",r=28,a=.51)
        c.layer(asset(c,code_sample),-20,94,1210,a=ramp(t,13,41))
        for j in range(3):
            a=window(t,62+14*j,67+14*j,74+14*j,79+14*j)
            c.box(-261,-4+78*j,989,38,CLAIM,r=6,a=a*.09)
        press=window(t,72,77,81,90)
        c.box(579,-99,87,67,BLUE,r=17,shadow=5,a=.92-.26*press)
        with c.place(579,-99,1.-.13*press):
            c.line(15,-12,15,6,"#ffffff",4)
            c.line(15,6,-15,6,"#ffffff",4)
            c.line(-15,6,-6,-3,"#ffffff",4)
            c.line(-15,6,-6,15,"#ffffff",4)
        u,v=arc(t,46,76,(426,111),(580,-101),32)
        c.pointer(u,v,2.63,hit=(t-77)/60,a=window(t,32,46,91,116))
    # The first flurry of captured tabs swiftly breaks through the lens.
    if t>=123:
        c.camera()
        # Pre-lap the very same array, angle, scale and camera into the
        # tail of the command. There is no cut to a blank wall.
        c.box(960,540,1921,1081,"#fae9df",a=ramp(t,123,150)*.83)
        flight(c,t-150)


# The opening wall is arranged by tone and silhouette, then physically
# collapses into the eligible blue rows. The film compression is solely
# editorial. The script visits pages sequentially in its own source order.
def order():
    items=list(range(96))
    random.Random(22817).shuffle(items)
    return {v:i for i,v in enumerate(items)}


RANK=order()
BLUE_ROWS=tuple(range(0,96,8))
READY=tuple(i for i in BLUE_ROWS if listing(i,"en")["stock"]>=40)
DUE=tuple(i for i in READY if listing(i,"en")["day"]<=3)
assert (len(READY),DUE)==(6,(0,24,32))


def countbar(c,t):
    r,_,_=evidence(c.lang)
    a=ramp(t,22,51)*(1-ramp(t,173,199))
    if a<.001:return
    units=[(0,330, r["checked"], "商品页","pages"),
           (76,767,r["blue"],"蓝色","in blue"),
           (112,1170,r["available"],"库存够 40 盏","stock ≥ 40"),
           (151,1604,len(r["quotes"]),"按时到货","on time")]
    c.camera()
    # A strip of the same warm cyclorama masks fly-away pages before
    # they can travel across the accumulating filter results.
    c.box(960,80,1924,206,"#fce7d9",a=.93*a)
    for i,(mark,x,count,cn,en) in enumerate(units):
        on=ramp(t,mark-7,mark+9)
        rise=ramp(t,mark-11,mark+14)
        with c.place(x,100+44*(1-a)+19*(1-rise),.95+.05*rise,alpha=a):
            if i:c.icon("right",-205,0,36,"#69584e",a=.53)
            c.text(-42,0,str(count),80,CLAIM if on>.5 else "#a99a92",705,"r","brand",
                   a=on,defocus=5*(1.-on))
            c.text(-20,4,c.L(cn,en),38 if i==2 else 43,BLACK,606,"l",a=.49+.51*on)
            if on>0:
                c.line(-125,63,-125+on*257,63,CLAIM,3,a=.76*on)


def tile(t,i):
    index=RANK[i]
    x,y,w=960+(index%12-5.5)*151,604+(index//12-3.5)*104,140
    phase=clamp((index%12+index//12)/18)
    fly=ease(t,-47+phase*45,19+phase*25)
    x+=879*(1-fly)
    y+=83*(1-fly)+53*sin(3.2*phase)*(1-fly)
    alpha=ramp(fly,0,.3)
    rot=-.077*(1.-fly)
    for j,(group,first,last,columns,size,spacing) in enumerate([
            (BLUE_ROWS,56,103,4,372,399),(READY,102,144,3,518,561),
            (DUE,145,188,3,549,581)]):
        k=ease(t,first+6*phase,last+4*phase)
        if not k:continue
        if i not in group:
            alpha*=1.-ramp(k,.17,.865)
            x+=(x-960)*.53*k
            y+=514*k*(-1 if (i//8+i)%2 else 1)
            w*=1.-.47*k
            rot+=(.32 if i%2 else -.3)*k
            break
        col=group.index(i)
        x=mix(x,960+(col%columns-(columns-1)*.5)*spacing,k)
        y=mix(y,608+(col//columns-(len(group)/columns-1)*.5)*(spacing*.654),k)
        w=mix(w,size,k)
        rot*=1-k
    return x,y,w,alpha,rot


def crawl(c,t):
    store(c,.13,6.,1.24)
    flight(c,t)


def flight(c,t):
    # An oblique pass over the product wall gives a real subject to the
    # numbers. As the camera levels out, the entire 12 x 8 array fits.
    x,y,k,v,p,b=path(t,(-27,859,371,3.94,-.51,.31,-.192),
        (0,1560,607,3.18,-.383,.26,-.139),
        (21,1210,535,1.82,-.14,.11,-.081),(50,960,540,1.,0.,0.,0.),
        (106,960,540,1.012,.061,-.012,.008),(144,960,540,.99,-.04,.017,-.008),
        (186,960,540,1.,0.,0.,0.))
    c.camera(x,y,k,v,p,b,.0074)
    for i in sorted(range(96),key=lambda i:(i in BLUE_ROWS,i in READY,i in DUE)):
        x,y,w,a,angle=tile(t,i)
        a*=ramp(t,-27,-7)
        if a<.001:continue
        h=w*820/1280
        u=ramp(t,180,206) if i in DUE else 0.
        if u:
            nx=485+DUE.index(i)*475
            x=mix(x,nx,u)
            y=mix(y,577,u)
            w=mix(w,385,u)
            h=w*820/1280
        c.layer(SITE/c.lang/f"{i+1:02}.png",x,y,w,r=w*.027,rot=angle,shadow=w*.041,a=a*(1-u))
        advance=(t-RANK[i]*.446)
        if -22<=advance<82:
            step=ramp(advance,0,58)
            c.pointer(x+w*(-.37+.74*step),y+h*(-.36+.52*step),min(1.56,w/97),
                      ["web","price","ship","stock"][i%4],badge=False,
                      a=a*window(advance,-22,-9,60,82),hit=(advance-47)/60)
    countbar(c,t)
    if t>180:
        c.camera()
        phones(c,t-200)


def handoff(c,t,j,x,y,k):
    r,m,_=evidence(c.lang)
    info=m[j]
    name=info["sku"]
    fresh=SITE/c.lang/(name+"-mobile.png")
    saved=SITE/c.lang/(name+"-saved.png")
    assert r["quotes"][j]["sku"]==name
    # Use measured element boxes, including natural Chinese and English
    # line-height differences. Hold the photographic state after press.
    def cell(key):
        z=info[key]
        # Land beside the price and date, leaving the digits unobscured.
        if key=="save":return z["x"]+z["width"]-38-195,z["y"]+z["height"]*.5-422
        if key=="unit":return z["x"]+z["width"]+17-195,z["y"]+4-422
        return z["x"]-42-195,z["y"]+z["height"]*.5-422
    hit=124+9*j
    emerge=ease(t,-20+4*j,11+j*3)
    depart=ease(t,192+4*j,229+3*j)
    if emerge<.001 or depart>=.9999:return
    x+=(j-1)*(1-emerge)*128
    y+=155*(1-emerge)-429*depart
    k=k*(.67+.33*emerge)*(.999-.25*depart)
    with c.place(x,y,k,angle=(1.-emerge)*.127*(j-1),
                 alpha=emerge*(1.-depart)):
        c.glass(0,0,423,877,r=38,thickness=15,frost=6,dye=.29,shadow=36)
        c.layer(saved if t>=hit else fresh,0,0,390,844,r=26)
        role=("stock","price","ship")[j]
        # Sweep from the photograph to quantity, day, freight and the
        # same compare button used by the real device-sized browser test.
        nx,ny=path(t,(-8,14,-232),(22,-45,-94),(41,*cell("unit")),
                   (62,*cell("stock")),(83,*cell("day")),(104,*cell("shipping")),
                   (hit,*cell("save")),(hit+17,*cell("save")),(hit+63,117,391))
        c.pointer(nx,ny,1.38,role,hit=(t-hit)/60,badge=t<37,
                  a=window(t,-2,13,hit+14,hit+36))
        for key,rest in [("stock",62),("day",83),("shipping",104)]:
            a=window(t,rest-12,rest-3,rest+5,rest+13)
            if a:
                _,b=cell(key)
                c.box(0,b,359,28,CLAIM,r=6,a=.092*a)


def phones(c,t):
    for j in [0,2,1]:
        handoff(c,t,j,485+j*475,575,.994)


def compare(c,t):
    store(c,.13+.41*ramp(t,36,103),6.,1.24)
    # Travel along the information columns. The negative is 7x the CSS
    # resolution, more than this lens can use even at its tightest point.
    x,y,k,v,p,b=path(t,(0,960,540,1.,0.,0.,0.),(30,948,545,1.,0.,0.,0.),
            (56,690,717,1.87,-.164,.061,-.045),
            (69,689,717,1.87,-.164,.061,-.045),
            (91,1065,796,2.17,.044,.087,.015),
            (109,1066,796,2.17,.044,.087,.015),
            (122,1148,810,1.73,.16,.116,.041),
            (149,975,591,1.05,.053,.017,.013),
            (177,960,540,.982,0.,0.,0.),(224,960,540,.94,0.,-.16,0.))
    c.camera(x,y,k,v,p,b,.004)
    phones(c,t)
    c.camera()
    a=window(t,136,154,183,197)
    if a:c.text(960,71+15*(1-a),c.L("三款入选，再算运费。","Three left. Add shipping."),
                60,BLACK,660,a=a)
    if t>202:table(c,t-225)


def cash(x):
    return f"¥{x:,}"


def table(c,t):
    data,_,rows=evidence(c.lang)
    deals=data["quotes"]
    best=deals[0]
    alternative=min(deals,key=lambda r:r["unit"])
    margin=alternative["total"]-best["total"]
    arrival=ease(t,-23,15)
    if arrival<.001:return
    out=ease(t,152,179)
    c.camera(960,540,.971+.031*arrival+.016*t/175,.082*(1-arrival)-.036*out,
             (1-arrival)*.24,.023*(1.-arrival),.003)
    # Display the CSV cells with their units and with the selected model
    # enlarged. Do not present the render as a screenshot of a spreadsheet.
    first=arrival*(1.-out)
    with c.place(960,592+457*(1.-arrival)-61*out,.942+.058*arrival,alpha=first):
        c.glass(0,0,1650,633,r=68,thickness=22,dye=.809,frost=31,shadow=58,col="#fffdfa")
        c.icon("table",-733,-244,46,TEAL)
        c.text(-689,-245,"quotes.csv",39,BLACK,640,"l",face="brand")
        c.text(728,-245,c.L("蓝色台灯  /  40 盏","40 blue table lamps"),32,SUB,552,"r")
        c.line(-750,-189,750,-189,"#dccfc6",1.6)
        header=rows[0]
        for x,label,align in [(-726,header[1],"l"),(-193,header[3],"r"),(-5,header[2],"r"),
                               (221,header[4],"r"),(487,header[5],"r"),(723,header[6],"r")]:
            c.text(x,-138,label,32,SUB,574,align)
        for j,row in enumerate(rows[1:]):
            y=-40+j*121
            a=ramp(t,-16+4*j,8+4*j)
            with c.place(0,y+(1-a)*57,alpha=a):
                focus=ramp(t,15,42) if j==0 else 0
                if focus:c.box(0,0,1547,114,"#c7e7fb",r=27,a=focus*.74)
                photo=CACHE/"lamps/print"/f"{int(row[0])-1:02}.png"
                c.layer(photo,-683,0,99,99,r=19)
                c.text(-601,0,row[1],48,BLACK,626,"l")
                for i,(x,s) in enumerate([(-193,cash(int(row[3]))),(-5,row[2]),
                                          (221,cash(int(row[4]))),(487,cash(int(row[5]))),
                                          (723,row[6])]):
                    color=CLAIM if j==0 and i in (3,4) else BLACK
                    pt=54 if i==3 else 42 if i!=4 else 37
                    c.text(x,0,s,pt,color,701 if i==3 else 540,"r")
                if j==1:
                    # Cheapest sticker price is not the cheapest delivered.
                    g=window(t,16,34,103,147)
                    c.line(-290,33,-192,33,"#cc4d0c",4,a=g)
        arrive=window(t,18,32,109,137)
        if arrive:
            u,v=arc(t,36,76,(-302,77),(271,-52),66)
            c.pointer(u,v,2.45,hit=(t-76)/60,a=arrive)
    # Both comparisons are for precisely forty lights. A reader can do
    # the arithmetic from the three stable rows for well over two seconds.
    a=window(t,-11,13,153,174)
    with c.place(960,157+24*(1.-a),alpha=a):
        lead=c.L("比单价最低的那款，省下","Save")
        end=c.L("","vs. the lowest unit price.")
        amount=cash(margin)
        words=[(lead,70,BLACK),(amount,95,CLAIM),(end,70,BLACK)]
        lengths=[metrics(s,pt,674,d=4) if s else 0 for s,pt,_ in words]
        x=-sum(lengths)/2-(39 if end else 17)
        for (s,pt,col),w in zip(words,lengths):
            if not s:continue
            c.text(x,0,s,pt,col,674,"l",track=0)
            x+=w+23


def shop(c,name):
    t=c.n-REEL[name]
    if name=="run":return run(c,t)
    if name=="crawl":return crawl(c,t)
    if name=="compare":return compare(c,t)
    store(c,.54,6.,1.24)
    return table(c,t)
