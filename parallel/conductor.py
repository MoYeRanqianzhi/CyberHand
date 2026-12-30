"""Choreography of the edit suite.

All measurements are in the same physical coordinate system as the ruler.
The contact and the film strip share a transform. The lens can circle
around a grab, including while the music unrolls, without slipping the
cursor off the waveform. Frame 0 is the last full-bleed painting.
"""
from functools import lru_cache
from math import sin,cos,pi
from editdesk import LAND
from paintroom import path
from timeline import mix,ease,ramp,clamp,arc,window


def lens(t):
    # Follow the clip down and under the bin, then race along the splice.
    # A deliberate pause over the grade makes the three color wheels
    # legible. Pull back in time to see the first edit recur in the gate.
    x,y,h=path(t,(0,960,342.5,513),(4,960,342.5,514),
        (52,936,524,1246),(71,887,507,1281),
        (99,439,457,682),(119,268,561,452),
        (145,290,792,355),(170,316,881,300),
        (198,452,916,283),(227,556,808,312),(249,826,842,370),
        (269,1323,708,540),(288,1648,454,434),(311,1656,406,383),
        (333,1517,452,568),(367,1015,543,1150),
        (405,941,433,1415),(472,982,428,1450),(541,962,431,1411),
        (599,947,448,1370),(627,962,503,1214),(654,960,418,1006),
        (682,961,352,688),(705,960,344,537),(720,960,342.5,513),
        (745,960,342.5,513),(748,960,342.5,513),(799,960,342.5,513))
    yaw,pitch,bank=path(t,(0,0,0,0),(4,0,0,0),(46,.33,-.115,.069),
        (70,.206,-.078,.042),(113,-.583,.26,-.175),(160,-.72,.438,-.194),
        (203,-.537,.31,-.105),(243,.187,.294,.092),(268,.52,.337,.163),
        (298,.477,-.128,.085),(316,.366,-.18,.058),(377,.132,.072,.039),
        (414,-.137,.018,-.018),(476,.08,.038,.019),
        (554,.127,.018,.027),(611,-.088,.045,-.021),
        (651,-.184,.07,-.044),(691,.072,.024,.008),(716,0,0,0))
    # Rack from paper to the lifted material, then to the grade. The
    # display's own 16:9 aperture exactly fills the first and last frames.
    focus=-24*window(t,75,114,148,175)
    falloff=.0036*window(t,9,55,637,706)+.0023*window(t,116,150,241,281)
    return x,y,1080/h,yaw,pitch,bank,falloff,focus,3100


def timecode(t):
    # A causal delayed monitor. Time accelerates across the past take,
    # catches the wide view, then runs at a fixed distance from the print.
    # The 25-frame delay is one beat, more than the asynchronous PNG
    # queue can hold. Every younger view is a *finished* previous frame.
    value=path(t,(0,899),(73,899),(137,111),(181,156),(228,214),
                (268,423),(292,587),(330,734),(373,857),(394,899),
                (440,944),(470,1007),(506,1120),(530,1234),(562,1316),
                (596,1390),(625,1473),(642,1517),(690,1565),
                (739,1614),(765,1640),(799,1674))[0]
    return min(value,t+875) if t>=600 else value


def monitor(frame):
    n=round(timecode(frame))
    assert 0<=n<=900+frame-1
    assert n<900 or 900+frame-n>=24
    return n


def controls(t):
    # The preview grade comes from these same handle locations. We return
    # to neutral before the recursion to avoid a tint compounding at depth.
    p,q=path(t,(0,1669,253),(61,1669,253),(134,1727,191),(177,1698,201),
             (261,1698,201),(298,1724,187),(328,1661,240),(470,1691,205),
             (532,1680,227),(617,1712,213),(672,1671,241))
    vals=path(t,(0,1688,1696,1696),(44,1688,1696,1696),
             (115,1761,1696,1696),(177,1710,1641,1757),(257,1710,1641,1757),
             (286,1634,1707,1682),(316,1735,1756,1742),
             (351,1682,1704,1729),(438,1724,1732,1681),(485,1664,1661,1723),
             (565,1715,1766,1739),(656,1682,1704,1729))
    return p,q,*vals


def spindle(t,i):
    # The hue vectors are also sampled by the preview shader. Each wheel
    # has a different radius, direction and point of release.
    a=(t-10*i)/28.*(1 if i!=1 else -1)+i*1.15
    r=(19+5*cos(a*1.66))*ramp(t,40+22*i,115+18*i)
    return 1548+141*i+r*cos(a),547+r*sin(a)


def editpoints(t):
    trim,split,level,fade=path(t,
        (0,865,1292,922,421),(55,865,1292,922,421),
        (121,762,1292,911,421),(177,817,1356,926,421),
        (247,866,1295,911,570),(330,804,1388,927,485),
        (414,741,1314,914,429),(498,849,1382,926,561),
        (579,761,1305,920,482),(659,871,1367,912,596))
    return trim,split,level,fade


# pickup, landing, grip in the source library, start width, screen-space
# bow, and fraction of the destination width measured from the left edge.
CUES={
    "reel":(71,164,(209,187),126,-56,.30),
    "score":(87,200,(138,479),223,-41,.135),
    "dissolve":(155,248,(256,75),139,-106,.29),
    "title":(170,224,(635,771),162,60,.86),
    "fx":(103,181,(268,588),145,-62,.38),
    "tail":(333,443,(1710,792),168,48,.37),
    "sync":(360,453,(241,533),209,-149,.29)
}


def carry(t,tag):
    start,stop,src,small,lift,anchor=CUES[tag]
    x,y,width,height=LAND[tag]
    size=ramp(t,start,start+25)
    if tag=="score":
        w=mix(small,width,ease(t,151,200))
    elif tag=="dissolve":
        # Unroll the transition only after the title has snapped in.
        # Keep the lettering at its native scale on the exposed leader.
        w=mix(small,width,ease(t,228,stop))
    else:
        w=mix(small,width,size)
    h=height*(.84+.16*size)
    dst=x+anchor*width,y+height*.374
    # The lengthening score reveals further samples on the right. Its grip
    # remains on the same sample instead of moving with the new right edge.
    a=anchor*width if tag in ("score","dissolve") else anchor*w
    u,v=arc(t,start,stop,src,dst,lift)
    if tag=="dissolve":
        # The dissolve is 344 units long. Flying it straight across T1
        # hid the subtitle operator precisely at the title's landing.
        # Come down the left lane first, then slide across on V2. Change
        # both the hand and the strip without moving either edit point.
        u-=169*window(t,165,211,222,stop)
        # Clear the lower edge of T1 before extending the leader on V2.
        v+=12.5*window(t,172,224,230,239)
    k=window(t,start,start+15,stop-18,stop)
    z=34*k
    return u-a+w*.5,v+.126*h,w,h,u,v,z


def crew(t):
    """Yield tip, state and label in order of depth.

    Physical drags are labelled. Passing hands can slip behind other
    performers without covering the area under inspection with captions.
    """
    p,q,temp,contrast,sat=controls(t)
    trim,split,level,fade=editpoints(t)
    seconds=timecode(t)/60
    spine=160+15.75*seconds
    # Positions after the drop are the next jobs, never a random walk.
    tails={
        "reel":[(193,341,951),(225,498,927),(273,271,746),(363,75,379),
                (453,236,305),(497,373,187),(547,68,168),(627,218,363),(681,428,463)],
        "score":[(232,527,968),(318,863,990),(382,605,971),(453,396,969),
                 (527,849,969),(609,1080,972),(669,771,968)],
        "fx":[(202,394,1024),(253,517,1016),(326,430,1029),(408,228,1032),
              (462,335,1028),(553,511,1038),(641,552,1009)],
        "dissolve":[(270,725,794),(329,589,792),(401,487,790),(504,730,784),
                    (582,595,801),(670,429,794)],
        "title":[(261,589,740),(315,715,742),(390,647,741),(448,622,742),
                 (522,786,741),(593,552,740),(652,699,744)],
        "tail":[(468,1754,870),(541,1811,818),(612,1584,865),(662,1732,869)],
        "sync":[(496,887,1035),(539,742,1031),(598,880,1022),(650,797,1040)]
    }
    # Secondary operators perform independent corrections to the picture,
    # tracks, audio envelope and grade. The controller coordinates are
    # always computed once and shared with the visible handles.
    trimtips=[
        ("curve",(p,q),[61,261,404,524,588]),
        ("tone",(temp,392),[56,263,324,433,555]),
        ("level",(contrast,425),[113,266,320,414,521]),
        ("grain",(sat,458),[126,251,399,486]),
        ("mask",spindle(t,0),[87,253,378,511]),
        ("light",spindle(t,1),[99,260,388,545]),
        ("mix",spindle(t,2),[123,275,429,566]),
        ("trim",(trim,787),[68,163,247,426,547]),
        ("sound",(1132,level),[60,173,330,463,582]),
        ("cut",(split,970),[107,192,289,392,507,602]),
        ("fade",(fade,881),[188,280,369,473,568]),
        ("head",(spine,710),[73,229,393,482,573]),
        ("speed",path(t,(0,1412,675),(94,1650,78),(162,1592,81),(238,1734,68),
                      (310,1393,100),(354,1316,622),(399,1256,805),(465,1178,789),(546,1262,798),(636,1331,807)),
                      [94,162,238,399,465,546]),
    ]
    for j,(role,(x,y),hits) in enumerate(trimtips):
        appear=17+(j*11)%24
        u=ramp(t,appear,appear+26)
        a=window(t,appear,appear+9,668,691)
        x,y=mix(953+185*cos(j*1.8),x,u),mix(374+156*sin(j*1.8),y,u)
        hit=t-max((f for f in hits if f<=t),default=-120)
        # At the grade, stagger the badges to expose the small knobs.
        named=role not in ("level","light","mix","grain")
        yield role,x,y,3.,a,hit,named
    for j,(tag,(start,stop,src,small,lift,anchor)) in enumerate(CUES.items()):
        _,_,_,_,x,y,z=carry(t,tag)
        appear=15+(j*5)%16
        a=window(t,appear,appear+10,669,690)
        if t<start:
            seq=[(appear,940+197*cos(2.7*j),369+147*sin(2.7*j))]
            if tag=="title":seq.extend([(62,771,707),(113,684,739)])
            if tag=="dissolve":seq.extend([(59,145,126),(123,286,96)])
            if tag=="tail":seq.extend([(63,1509,789),(171,1540,873),(244,1707,785)])
            if tag=="sync":seq.extend([(60,1323,1017),(172,780,956),(246,202,530)])
            x,y=path(t,*seq,(start,*src))
        elif t>stop:
            x,y=path(t,(stop,x,y),*tails[tag])
        role="copy" if tag=="title" else tag
        hit=min((t-f for f in [start,stop,*[k[0] for k in tails[tag]]] if t>=f),default=99)
        yield role,x,y,z+4,a,hit,True


def assistants(t):
    # Staggered waves lock markers onto adjacent trims in the wide.
    # At the macro distances the lead trio alone owns the foreground.
    roles=("fx","leaf","ink","red","blue","speed","level","notes","fade")
    for i in range(33):
        offset=(i*17)%39
        reveal=window(t,347+offset,382+offset,594+offset*.51,655+offset*.3)
        if not reveal:continue
        row=i%3
        j=i//3
        x=[181,278,386,608,753,885,1035,1141,1289,1489,1725][j]
        y=[739,846,956][row]
        # Read the 33 hands as operators, even at phone size. Separate
        # launch points by the bin, the time ruler and the scopes. Their
        # three routes leave the middle of the live monitor unobstructed.
        # Each row hits its own marks. At no time should this be a
        # rigid lattice travelling in unison over the footage.
        u=ramp(t,357+offset,411+offset+5*(j%3))
        w=ramp(t,439+offset,487+offset+10*(i%4))
        v=ramp(t,519+offset,569+offset+7*(j%4))
        if j<4:
            x0,y0=57+112*row,186+j*103
        elif j<8:
            x0,y0=515+(j-4)*173+row*57,644+22*row
        else:
            x0,y0=1497+(j-8)*136,168+157*row
        x+=((j*7+row*11)%29)-12
        y+=9*sin(1.83*i)
        a=mix(x0,x,u)+(33+25*sin(i*3.79)+26*(j%2))*w-(45+19*cos(i*2.3))*v
        b=mix(y0,y,u)-(237+43*row)*u*(1.-u)
        b+=w*[38*(j%2),58-37*(j%2),30*(j%3)-14][row]
        b+=v*[16-34*(j%2),-31+28*(j%3),20-39*(j%2)][row]
        yield roles[i%9],a,b,reveal,(t-offset)%77
