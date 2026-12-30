"""The independent entry points, protocol interlude and release draft.

Typography outside the product is a film title. Model support, a real-time
voice connection and the preview branch's sign-in are three different beats.
No account screen, provider response or published release is simulated.
"""
from math import sin,cos,pi
from pathlib import Path
import json

from PIL import Image

from continuity import (CACHE, ROOT, NATIVE, REEL, EDITOR, REPO, URL, PRODUCT, choose,
                        read, ease, ramp, window, key, arc, mix)
from paint import (Page, BLUE, SUB, MUTED, TEAL, BLACK, MILK, COLD, RED, HAIR, GOLD,
                   PURPLE, photo, gradient, metrics, font)
from arrival import asset, SPECTRUM, OCEAN, window_controls
from inspect_site import result, COMMAND


def entry(c,t):
    c.start(still=.94,soft=1.7)
    a=window(t,-3,26,191,226)
    v=window(t,40,74,198,230)
    c.camera(960,540,.906+.082*ease(t,0,206),.074-.13*ramp(t,0,211),.03,.018-.04*ramp(t,0,215),.012)
    c.text(960,151,c.L("也能单独使用。","Use either one on its own."),81,
           BLACK,670,a=a,maxw=1674)
    with c.place(497-181*(1-a),578,.94,alpha=a):
        c.text(0,-214,"CLI",99,BLUE,700,face="brand",stops=OCEAN)
        c.glass(0,37,849,254,r=38,thickness=13,dye=.82,frost=24,shadow=49)
        c.icon("shell",-366,-35,30,TEAL)
        c.text(-331,-35,"Terminal",24,BLACK,625,"l")
        c.icon("more",369,-35,26,SUB)
        c.line(-387,-3,387,-3,HAIR)
        c.text(-371,48,"> "+COMMAND,32,BLACK,541,"l","mono",track=0)
        msg=json.dumps(result(c.lang,True),ensure_ascii=False)
        c.text(-371,109,msg,23,TEAL,547,"l","mono",track=0,a=ramp(t,23,58))
        c.text(0,293,c.L("一条命令，反复执行。","Run the same script again."),39,BLACK,603)
    with c.place(1422+181*(1-v),578,.94,alpha=v):
        c.text(0,-214,"Harness",99,BLUE,700,face="brand",stops=SPECTRUM)
        # A real editor take as a whole. No secondary painted buttons.
        with c.place(0,49,.663,origin=(960,561)):
            c.native("go",frame=min(99,max(0,c.index-REEL["connect"]-48)))
        c.text(0,293,c.L("按 Alt+X，直接交代任务。","Press Alt+X and ask."),39,BLACK,603)


def connect(c,t):
    if c.index<REEL["connect"]+225:
        entry(c,t)
        return
    q=t-225
    c.start()
    c.layer(c.negative_frame("duet",c.index-REEL["connect"]-225),960,540,1920,1080)
    # Equal prominence, separate provider capabilities. Login belongs
    # only to the feature branch at the pinned release rehearsal.
    cards=[
        (19,146,"DeepSeek API",c.L("接入对话与语音服务。","Chat and voice services."),
         c.L("转写  ·  播报  ·  搜索","Transcription, speech and search")),
        (148,287,c.L("全双工语音","Full-duplex voice"),
         c.L("边说，边听。随时插话。","Listen, speak and interrupt."),
         "Qwen Realtime    /duplex"),
        (289,454,"OpenAI Skydive",c.L("浏览器或设备码登录。","Browser or device sign-in."),
         c.L("预览功能  ·  需服务授权","Preview  ·  Authorized access required")),
    ]
    # Clear the previous type before laying in the new provider, even
    # across shutter samples. The crystal continues moving on its own.
    # The two title changes fall on the bowed attacks at 8134 and 8275.
    assert all(left[1]+2<=right[0] for left,right in zip(cards,cards[1:]))
    for j,(start,stop,name,caption,small) in enumerate(cards):
        vis=window(q,start,start+18,stop-18,stop)
        if vis<.002:continue
        with c.place(120,503+64*(1-vis)*(1 if q<start+27 else -1),alpha=vis):
            c.text(0,-73,name,91,BLACK,685,"l",face="zh" if j==1 and c.zh else "brand",maxw=776)
            c.text(3,57,caption,60,BLUE,621,"l",stops=SPECTRUM,maxw=767)
            c.text(5,176,small,34,SUB,550,"l",face="mono" if j==1 else None,maxw=747)
    if q>353:
        # Centred in the space inside the rotating prisms. This is an
        # editorial symbol, not an account control.
        a=window(q,356,389,429,450)
        c.icon("lock",1366,538,141,"#2e4ab5",a=a)


INK="#1f2328"
MUTE="#59636e"
RIM="#d1d9e0"
WASH="#f6f8fa"
LINK="#0969da"
GREEN="#1a7f37"
ADDRESS=URL+"/releases/new"
MARGIN=302


def chrome(lang):
    L=lambda z,e:choose(lang,z,e)
    p=Page(1920,212,"white",3)
    p.box(0,0,1920,51,"#e1e8f3")
    p.box(17,9,425,49,"white",12)
    p.icon("tag",46,30,19,INK)
    p.text(70,30,L("起草新版本","New release")+"  ·  "+REPO,16,INK,543)
    p.icon("x",417,30,15,MUTE)
    p.icon("plus",478,28,20,MUTE)
    window_controls(p,1794,25)
    for i,name in enumerate(["left","right"]):p.icon(name,36+i*49,79,23,MUTE)
    p.arc(136,79,10,4,295,MUTE,2)
    p.line(140,68,149,72,MUTE,2.1)
    p.line(149,72,149,63,MUTE,2.1)
    p.box(177,57,1510,44,"#eff3f9",23)
    p.icon("sliders",203,79,19,SUB)
    p.text(229,79,ADDRESS,22,INK,546)
    p.icon("star",1656,79,20,SUB)
    p.icon("download",1737,79,21,MUTE)
    p.icon("grid",1793,79,20,MUTE)
    p.icon("more",1874,79,23,INK)
    p.box(0,107,1920,105,WASH)
    p.line(0,107,1920,107,RIM)
    p.box(24,122,36,34,None,6,RIM)
    p.icon("hamburger",42,139,19,INK)
    p.text(80,139,"GitHub",22,INK,775,face="brand",track=-1.1)
    p.line(176,126,176,152,RIM)
    p.text(203,139,REPO.split("/")[0],18,INK,524)
    p.text(368,139,"/",18,MUTE)
    p.text(399,139,"CyberHand",18,INK,684)
    p.box(1181,121,421,36,None,7,RIM)
    p.icon("search",1203,139,18,MUTE)
    p.text(1224,139,L("输入 / 开始搜索","Type / to search"),16,MUTE,465)
    for j,icon in enumerate(["plus","issue","pull","mail"]):
        x=1652+57*j
        p.box(x-18,121,36,36,None,7,RIM)
        p.icon(icon,x,139,19,INK)
    p.dot(1881,139,18,"#e4ecf6",RIM)
    p.text(1881,139,"C",20,BLUE,656,"m")
    x=38
    for j,(icon,name) in enumerate(zip(["code","issue","pull","play","grid","file","lock","chart","sliders"],
        L(["代码","议题","拉取请求","Actions","项目","Wiki","安全","洞察","设置"],
          ["Code","Issues","Pull requests","Actions","Projects","Wiki","Security","Insights","Settings"]))):
        p.icon(icon,x,187,20,MUTE)
        width=p.text(x+22,187,name,16,INK,644 if not j else 512)
        if j==0:p.box(x-17,208,width+56,3,"#fd8c73",1)
        x+=width+79
    p.line(0,211,1920,211,RIM)
    return p


def draft_body(lang):
    """An unsent, localized draft. Omit all release dates, stars, download
    counts and version suffixes. The lower field is a Markdown preview.
    """
    L=lambda z,e:choose(lang,z,e)
    p=Page(1920,868,"#fff",2.5)
    x=MARGIN
    p.text(x,58,"Releases",32,LINK,585)
    p.text(x+151,58,"/",30,MUTE)
    p.text(x+185,58,L("新建版本","New release"),32,INK,635)
    p.line(x,105,1618,105,RIM)
    p.box(x,134,168,47,WASH,8,RIM)
    p.icon("tag",x+24,157,20,MUTE)
    p.text(x+47,157,PRODUCT,21,INK,628)
    p.icon("expand",x+144,157,18,INK)
    p.box(x+184,134,216,47,WASH,8,RIM)
    p.icon("branch",x+208,157,20,MUTE)
    p.text(x+228,157,L("目标分支   main","Target   main"),18,INK,538)
    p.icon("expand",x+374,157,18,INK)
    p.box(1363,134,255,47,WASH,8,RIM)
    p.text(1491,157,L("生成发行说明","Generate release notes"),18,INK,630,"m")
    p.box(x,211,1618-x,77,"white",9,RIM)
    p.text(x+23,249,"CyberHand "+PRODUCT,36,INK,625)
    p.box(x,321,1618-x,399,"white",9,RIM)
    p.box(x+1,322,1616-x,54,WASH,8)
    p.line(x,375,1618,375,RIM)
    p.text(x+60,350,L("编写","Write"),18,MUTE,550,"m")
    p.box(x+118,329,146,54,"white",8,RIM)
    p.box(x+119,367,144,27,"white")
    p.text(x+191,353,L("预览","Preview"),18,INK,619,"m")
    p.icon("more",1575,348,23,MUTE)
    p.text(x+40,438,L("让 AI 操作电脑，也能写代码。","An agent that works on your desktop and in your codebase."),
           33,INK,677,maxw=1180)
    p.line(x+40,477,1577,477,RIM)
    for i,line in enumerate(L([
        "操作桌面与浏览器，分工完成任务。",
        "用 cyberhand run 批量检查网页。",
        "读取代码，修改文件，运行测试。"],[
        "Operate desktop apps and browsers across a team of agents.",
        "Run repeatable browser checks with cyberhand run.",
        "Read source files, make changes and test the result."])):
        p.dot(x+56,530+i*54,4,INK)
        p.text(x+81,530+i*54,line,24,INK,510)
    p.line(x,753,1618,753,RIM)
    p.box(x,784,203,49,"#1f883d",8,"#1a7f37")
    p.text(x+101,808,L("发布版本","Publish release"),19,"white",610,"m")
    p.box(x+220,784,186,49,WASH,8,RIM)
    p.text(x+313,808,L("保存草稿","Save draft"),19,INK,613,"m")
    return p


def github(c,t):
    # The last image must be the exact front face of the centre monitor.
    # Hold framing as the cursor approaches Save draft. Never hit Publish.
    c.start("#edf3fe")
    x,y,z,yaw,pitch,roll=key(t,
        (-15,704,242,1.562,-.115,.049,-.039),(46,656,213,1.613,-.051,.027,-.016),
        (133,717,254,1.422,.044,.013,.016),(231,945,508,1.043,.014,-.012,.007),
        (291,960,540,1.,0.,0.,0.))
    c.camera(x,y,z,yaw,pitch,roll,.005)
    c.box(960,540,1920,1080,"#ffffff",r=9,shadow=48)
    c.layer(asset(c,draft_body),960,646,1920,868)
    c.layer(asset(c,chrome),960,106,1920,212)
    c.box(1501,270,203,46,"#fff9e8",r=24,stroke=0)
    c.box(1501,270,203,46,"#d4ae4e",r=24,stroke=1.2)
    c.text(1501,270,c.L("发布草稿","Draft"),21,"#86600d",652)
    a,b=arc(t,92,208,(1046,451),(623,560),58)
    if t>218:a,b=arc(t,218,301,(623,560),(657,1030),-63)
    c.pointer(a,b,2.14,a=ramp(t,48,81),phase=min(t,330)/60)
