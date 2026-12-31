"""Common setup, three Ollama routes, first known answer and error fixes."""
from math import sin
import json

from art import (BLUE, DIM, INK, PAPER, R, SAMPLE, TEAL, VIOLET, label,
                 paint, plate, pointer, step, width)
from board import command, editor_insert, folio, mono, panel, spread, terminal_font
from course import ROUTES
from guidebook import CLOUD_ID, GO_KEY, LOCAL, LOCAL_ID, PICK, PULL, SIGN_IN, terminal_receipt
from ink import click, guide, travel
from providers import (CAPS, CREDENTIAL, DEFAULT, ENDPOINT, IDENTITY, SESSION, WHOLE,
                       final_form, id_span, key, openai, save_use)
from stage import Camera, editor, section, track


def setup(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    if op=="open":
        editor_insert(c,s,"settings","打开模型配置" if z else "Open model settings",
                      "/providers    +    Enter",.44)
    elif op=="command":
        command(c,s,"从终端打开模型配置" if z else "Open model settings from a terminal",
                [("chh providers","")],emphasis=(0,"providers"))
    elif op=="terms":
        a=step(.28*d,.56*d,t)
        frame=[("渠道" if z else "Provider","请求发到哪儿" if z else "Where to send it","api.openai.com"),
               ("模型" if z else "Model","请谁来回答" if z else "Who answers",ROUTES["openai"]["model"])]
        for i,(name,note,address) in enumerate(frame):
            x=97.+i*933.
            y=289.+(1-a)*i*22
            panel(c,s,(x,y,792.,469.),52.,i==1)
            label(c,name,x+72.,y+123.,64,720,INK)
            label(c,note,x+73.,y+215.,39,544,DIM)
            mono(c,address,x+73.,y+362.,51,643.,BLUE)
        guide(c,"arrow",(852,526,136,-23),t,d*.36,.89,2,size=7.2)
    elif op=="key":
        folio(c,s,"","API Keys",("开发者控制台","创建 API 密钥","确认可用额度") if z else
              ("Developer console","Create an API key","Check your balance"),
              "准备密钥" if z else "Get your key")
    elif op=="private":
        section(c,s,"","保管好密钥" if z else "Keep it private",
                "别贴进聊天，别分享截图" if z else "No chats or screenshots")
        cam=Camera(c,key(s,"openai","channel"),track(DEFAULT,CREDENTIAL,step(.01,1.35,t)))
        cam.circle("secret",t,d*.34,.99,153,variant=2)
    elif op=="choose":
        label(c,"跳到你用的那一章" if z else "Jump to your provider",
              98,246,70,735,INK,cap=1490)
        values=[
            ("开发平台" if z else "API access",
             ["OpenAI", "Anthropic", "OpenRouter", "DeepSeek"]),
            ("平台与套餐" if z else "Platforms and plans",
             ["百炼    /    Qwen" if z else "Model Studio    /    Qwen", "MiniMax    /    GLM",
              "Kimi    /    MiMo", "OpenCode Go"]),
            ("其他方式" if z else "More options",
             ["Ollama Cloud", "Ollama    /    "+("本地模型" if z else "Local models"),
              "直接编辑配置文件" if z else "Edit configuration files"])]
        for i,(group,items) in enumerate(values):
            xx=94.+582.*i
            yy=319.+22*(1.-step(-.03+i*.09,.78+i*.09,t))
            panel(c,s,(xx,yy,555.,546.),43.,warm=i==1)
            label(c,group,xx+42,yy+96.,42,680,BLUE,cap=475.)
            c.drawLine(xx+42,yy+138.,xx+504.,yy+138.,paint(BLUE,.22,1.4))
            for j,item in enumerate(items):
                n=label(c,item,xx+43,yy+223.+j*79,35,573,INK,cap=464)
                if i==2 and j in (1,2):
                    when=(.325 if j==1 else .684)*d
                    guide(c,"line",(xx+42,yy+241+j*79,n,7),t,when,.75,j,
                          tip=t<when+1.26,size=5.8,lift=.04)
    elif op=="inputs":
        spread(c,s,"按服务商列出的输入类型勾选" if z else "Match the provider’s input list",[
            ("截图、照片" if z else "Screenshots and photos","图片" if z else "Image"),
            ("录音" if z else "Recordings","音频" if z else "Audio"),
            ("视频文件" if z else "Video files","视频" if z else "Video")],columns=932)
    elif op=="outputs":
        section(c,s,"OpenAI","输出模态" if z else "Model output",
                "仅文本" if z else "Text only",
                "实时通话单独设置" if z else "Live calls have their\nown settings.")
        # Pull back to show that file inputs and realtime choices are
        # separate. End over the same crop used to start the Save move.
        view=track(CAPS,(663.,278.,1.36),step(-.1,.245*d,t))
        view=track(view,CAPS,step(.54*d,.745*d,t))
        cam=Camera(c,key(s,"openai",final_form("openai")),view)
        if t<d*.56:
            x,y,_,h=cam.hit('Toggle("input", "live_audio")')
            x2,_,w,_=cam.hit('Toggle("input", "live_video")')
            guide(c,"ring",(x-6,y-8,x2+w-x+12,h+16),t,.279*d,.68,3,size=4.5,
                  tip=t<.531*d,opacity=1.-step(.495*d,.555*d,t))
        else:
            cam.circle('Toggle("output", "text")',t,.73*d,.8,variant=2)
    elif op=="media":
        section(c,s,"","检查附件" if z else "Check the file",
                "模型输入" if z else "Model inputs",
                "再核对接口支持的文件类型" if z else "Check which file types\nthe endpoint accepts.")
        cam=Camera(c,key(s,"mimo",final_form("mimo")),CAPS)
        left,y,w,h=cam.hit('Toggle("input", "image")')
        right,_,w,_=cam.hit('Toggle("input", "video")')
        guide(c,"ring",(left-8.,y-8.,right-left+w+16,h+18.),t,.24*d,1.17,3,size=4.95)
    elif op=="shared":
        folio(c,s,"OpenAI","/providers",
              ("添加渠道并保存","添加模型并保存","设为主模型") if z else
              ("Add and save a provider","Add and save a model","Select Use model"),
              "接入模型" if z else "Connect a model")
    else:
        raise KeyError(op)


def local(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    name="Ollama"
    def show(view,look):
        return Camera(c,key(s,"studio",view),look)
    if op=="signin":
        command(c,s,"登录 Ollama Cloud" if z else "Sign in to Ollama Cloud",
                [(SIGN_IN,"")],emphasis=(0,"signin"))
    elif op=="proxy":
        spread(c,s,"通过本机连接 Ollama Cloud" if z else "Ollama Cloud via the local server",[
            ("服务地址" if z else "Base URL",LOCAL),
            ("API 密钥" if z else "API key","留空" if z else "Leave blank"),
            ("模型 ID" if z else "Model ID",CLOUD_ID)],focus=3)
        # The colon is part of the model name on the local relay.
        prefix=CLOUD_ID.removesuffix(":cloud")
        xx=624.+width(prefix,44,620)
        guide(c,"ring",(xx-13.,699.,width(":cloud",44,620)+27.,82.),t,
              d*.435,.98,3,size=5.6)
    elif op=="pair":
        # Matched columns are more legible than asking a viewer to hold
        # two addresses, key rules and name suffixes in working memory.
        label(c,"Ollama Cloud",96,247,71,725,INK)
        for i,(tag,auth,host,model) in enumerate([
                ("直接连云端" if z else "Direct cloud","API Key",ROUTES["cloud"]["base"],ROUTES["cloud"]["model"]),
                ("通过本机服务" if z else "Through the app","ollama signin",LOCAL,CLOUD_ID)]):
            x=97+i*875
            panel(c,s,(x,308,841.,551.),47.,warm=bool(i))
            label(c,tag,x+61,413,50,690,INK)
            label(c,auth,x+63,505,35,540,BLUE)
            mono(c,host,x+61,625,41,724,DIM)
            # Match the size of both IDs. Call out only the suffix that
            # the local server needs, keeping the base string aligned.
            font=terminal_font(39.)
            base=ROUTES["cloud"]["model"]
            tw=mono(c,base,x+61,752,39.,rgb=INK)
            if i:
                assert model==base+":cloud" and font.measureText(model)<726.
                tail=mono(c,":cloud",x+61+tw,752,39.,rgb=BLUE)
                guide(c,"ring",(x+55+tw,703,tail+18,74),t,d*.591,.86,1,size=5.5)
            else:
                guide(c,"line",(x+61,776,tw,6),t,.69,.96,i,tip=t<.49*d,size=5.8)
    elif op=="install":
        folio(c,s,name,"ollama.com/download",
              ("选择操作系统","下载并安装","启动 Ollama") if z else
              ("Choose your OS","Download and install","Launch Ollama"),
              "在本地运行" if z else "Run locally")
    elif op=="pull":
        command(c,s,"下载本地模型" if z else "Download a local model",
                [(PULL,"")],emphasis=(0,LOCAL_ID))
    elif op=="list":
        command(c,s,"复制 NAME 列的完整名称" if z else "Copy the full name under NAME",[(PICK,LOCAL_ID)])
        guide(c,"ring",(214.,589.,terminal_font(38.).measureText(LOCAL_ID)+45.,88.),
              t,d*.54,.95,1,size=5.5)
    elif op=="channel":
        section(c,s,name,"添加渠道" if z else "Add provider","studio","openai-completions")
        a,b=d*.23,d*.63
        state="start" if t<a else "blank" if t<b else "name"
        cam=show(state,WHOLE if t<a else track(WHOLE,DEFAULT,step(a,a+1.,t)))
        if t<a:
            cam.tap("NewProvider",t,a-.11)
        elif t<b:
            cam.tap("id",t,b-.12,.12)
        else:
            cam.circle("api",t,b+.43,.86,172,variant=2)
    elif op=="address":
        section(c,s,name,"服务地址" if z else "Base URL",LOCAL)
        mid=.34*d
        cam=show("name" if t<mid else "channel",track(DEFAULT,ENDPOINT,step(.13,1.42,t)))
        if t<mid:
            cam.tap("base_url",t,mid-.14,.16)
        else:
            cam.underline("base_url",t,171,mid+.61,.92)
    elif op=="empty":
        section(c,s,name,"密钥留空" if z else "Leave it blank",
                "保存渠道" if z else "Save provider")
        a,b=d*.56,d*.89
        v=track(ENDPOINT,(570.,389.,1.54),step(-.21,.89,t))
        v=track(v,WHOLE,step(d*.27,a-.53,t))
        cam=show("channel" if t<a else "saved" if t<b else "empty",v)
        if t<a-.89:
            cam.circle("secret",t,.59,.78,232,opacity=1-step(.3*d,.42*d,t))
        elif t<a:
            cam.tap("Save",t,a-.11,.65)
        elif t<b:
            cam.tap("NewModel",t,b-.12)
    elif op=="model":
        section(c,s,name,"模型 ID" if z else "Model ID",LOCAL_ID,
                "保留小数点和冒号" if z else "Keep the dot and colon.")
        paste=.369*d
        cam=show("empty" if t<paste else "deployed",track(WHOLE,IDENTITY,step(-.05,paste-.36,t)))
        if t<paste:
            cam.tap("id",t,paste-.11,.12)
        else:
            cam.underline("id",t,id_span(LOCAL_ID),paste+.44,.82)
    elif op=="active":
        section(c,s,name,"设为主模型" if z else "Use model","studio/"+LOCAL_ID,
                "保持 Ollama 运行" if z else "Leave Ollama running.")
        save_use(c,s,"studio")
    else:
        raise KeyError(op)


def finish(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    if op=="pick":
        editor_insert(c,s,"pick","切换主模型" if z else "Switch your main model",
                      "/model    +    Enter",when=.52)
    elif op in ("prompt","send"):
        send=op=="send"
        if not send:
            editor_insert(c,s,"hello","发送第一条消息" if z else "Send your first message",when=.37)
            return
        # Continue from the exact previous draft, then let it fold away
        # after Send. An empty frame must never stand in for a reply.
        at=d*.384
        a=step(at+.13,at+.68,t)
        editor(c,s,"hello",(141.+a*167,380.+a*150,1638.-334*a,(1638.-334*a)*640/3120),1-a)
        x,y=1605.,539.
        tip=travel((1129,688),(x,y),(t-at+1.47)/1.39,-80)
        pointer(c,*tip,t,2.18,1-step(.05,.145,abs(t-at)),step(at-1.69,at-1.09,t)*(1-a))
        click(c,x,y,t-at)
        label(c,"Enter",960,827,43,618,BLUE,1.-a,align=.5)
        if a:
            label(c,"等待回复" if z else "Waiting for a reply",960,530,66,665,INK,a,align=.5)
            for i in range(3):
                c.drawCircle(923+i*37,608+9*sin(5.4*t-i),8,paint([BLUE,TEAL,VIOLET][i],a))
    elif op=="reply":
        response=plate(s.lang+"/reply")
        label(c,"收到第一条回复" if z else "Your first reply",
              960.,282.,75,727,INK,align=.5,cap=1590.)
        p=step(-.21,1.19,t)
        w=1385.+135*p
        h=w*response.height()/response.width()
        rect=R(960.-w/2,563.-h/2+(1-p)*120,w,h)
        c.drawImageRect(response,rect,SAMPLE,paint(PAPER,p))
        guide(c,"check",(943,805,63,54),t,1.32,.61,size=7.)
    elif op=="cli":
        command(c,s,"列出模型" if z else "List your models",[("ch models",terminal_receipt()["model"])],
                "从返回的 JSON 里，找到 models 下的完整名称" if z else
                "In the JSON result, look for the full name under models.")
    elif op=="choose":
        result=terminal_receipt()
        # The CLI returns JSON. Expose the actual field name so a viewer
        # can locate the answer among the other keys in a live terminal.
        line='"message": ' + json.dumps(result["message"])
        note=("渠道 ID / 模型 ID" if z else "Provider ID / Model ID") if t<d*.64 else (
              "在返回的 JSON 里查看 message" if z else "Look for message in the JSON result.")
        command(c,s,"命令行选择模型" if z else "Select a model in the terminal",
                [(result["command"],line)],note,emphasis=(0,result["model"]))
    elif op=="auth":
        spread(c,s,"检查密钥和权限" if z else "Check the key and access",[
            ("401","密钥是否正确，环境变量是否覆盖了密钥" if z else "Check the key and environment variable"),
            ("403","账户是否有权限使用这个模型" if z else "Check that your account can use this model")],columns=391.)
    elif op=="path":
        spread(c,s,"检查路径和额度" if z else "Check the path and limits",[
            ("404","协议、地址、模型 ID" if z else "Protocol, base URL and model ID"),
            ("429","剩余额度、频率限制和重试时间" if z else "Balance, rate limits and retry time")],columns=391.)
    elif op=="header":
        section(c,s,"OpenCode Go","缺少请求头" if z else "Missing header",GO_KEY,
                "编辑渠道，填写会话请求头" if z else "Edit provider, then\nfill in Session header.")
        a=d*.52
        cam=Camera(c,key(s,"go","missing" if t<a else "channel"),track(WHOLE,SESSION,step(.05,1.31,t)))
        if t<a:
            cam.tap("session_header",t,a-.12,.12)
        else:
            cam.underline("session_header",t,125.,a+.26,.8)
    elif op=="tools":
        openai(c,s,"tools")
    elif op=="local":
        command(c,s,"检查本地服务" if z else "Check the local server",[(PICK,LOCAL_ID)],
                LOCAL)
    else:
        raise KeyError(op)


def draw(c,s,kind,op):
    {"setup":setup,"local":local,"finish":finish}[kind](c,s,op)
