"""Common setup, three Ollama routes, first known answer and error fixes."""
from math import sin

import skia as sk

from art import (BLUE, DIM, INK, PAPER, R, SAMPLE, TEAL, VIOLET, box, clamp, grad,
                 label, lerp, paint, photo, plate, pointer, step, width)
from board import command, editor_insert, folio, mono, panel, spread
from course import ROUTES
from guidebook import CLOUD_ID, GO_KEY, LOCAL, LOCAL_ID, PICK, PULL, SIGN_IN
from ink import click, guide, mark, travel
from providers import (CAPS, CHOOSE, CLOSE_SAVE, CREDENTIAL, DEFAULT, ENDPOINT, IDENTITY,
                       MENU, MODEL, SESSION, WHOLE, key, openai, selection)
from stage import Camera, editor, section, track


def setup(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    if op=="open":
        editor_insert(c,s,"settings","打开模型配置" if z else "Open model settings",
                      "/providers    +    Enter",.44)
    elif op=="command":
        command(c,s,"从终端打开" if z else "Open from a terminal",[("chh providers","")],
                "直接打开模型配置" if z else "Open model settings directly.",emphasis=(0,"providers"))
    elif op=="terms":
        a=step(.28*d,.56*d,t)
        label(c,"渠道和模型" if z else "Provider and model",100,261,72,725,INK)
        frame=[("渠道" if z else "Provider","请求发到哪儿" if z else "Where to send it","api.openai.com"),
               ("模型" if z else "Model","请谁来回答" if z else "Who answers","gpt-5.4-mini")]
        for i,(name,note,address) in enumerate(frame):
            x=97.+i*933.
            y=340.+(1-a)*i*22
            panel(c,s,(x,y,792.,469.),52.,i==1)
            label(c,name,x+72.,y+123.,64,720,INK)
            label(c,note,x+73.,y+215.,39,544,DIM)
            mono(c,address,x+73.,y+362.,51,643.,BLUE)
        guide(c,"arrow",(852,577,136,-23),t,d*.36,.89,2,size=7.2)
    elif op=="key":
        folio(c,s,"API","API Keys",("开发者控制台","创建 API 密钥","确认可用额度") if z else
              ("Developer console","Create an API key","Check your balance"),
              "准备密钥" if z else "Get your key",foot="接入云端模型" if z else "Cloud models")
    elif op=="private":
        section(c,s,"API Key","保管好密钥" if z else "Keep it private",
                "只填密钥栏" if z else "Use the key field",
                "别贴进聊天，别分享截图" if z else "Keep it out of chats\nand screenshots.",
                "保存在 auth.json" if z else "Stored locally in auth.json")
        cam=Camera(c,key(s,"openai","channel"),track(DEFAULT,CREDENTIAL,step(.01,1.35,t)))
        cam.circle("secret",t,d*.34,.99,153,variant=2)
    elif op=="choose":
        label(c,"跳到你用的那一章" if z else "Jump to your provider",
              98,246,70,735,INK,cap=1490)
        label(c,"按章节跳转" if z else "Chapter list",1821.,240.,30,606,BLUE,align=1.)
        values=[
            ("开发平台" if z else "API access",
             ["OpenAI", "Anthropic", "OpenRouter", "DeepSeek"]),
            ("平台与套餐" if z else "Platforms and plans",
             ["百炼    /    Qwen" if z else "Model Studio    /    Qwen", "MiniMax    /    GLM",
              "Kimi    /    MiMo", "OpenCode Go"]),
            ("云端或本地" if z else "Cloud or local",
             ["Ollama Cloud", "Ollama    /    "+("本地模型" if z else "Local models")])]
        for i,(group,items) in enumerate(values):
            xx=94.+582.*i
            yy=319.+22*(1.-step(-.03+i*.09,.78+i*.09,t))
            panel(c,s,(xx,yy,555.,546.),43.,warm=i==1)
            label(c,group,xx+42,yy+96.,42,680,BLUE,cap=475.)
            c.drawLine(xx+42,yy+138.,xx+504.,yy+138.,paint(BLUE,.22,1.4))
            for j,item in enumerate(items):
                n=label(c,item,xx+43,yy+223.+j*79,35,573,INK,cap=464)
            if i==2:
                guide(c,"line",(xx+42,yy+325,n,7),t,d*.57,.89,3,size=5.8)
                guide(c,"arrow",(xx+71,yy+457,271,-77),t,d*.8,.72,1,tip=False,size=7.)
    elif op=="shared":
        folio(c,s,"OpenAI","/providers",
              ("添加渠道并保存","添加模型并保存","设为主模型") if z else
              ("Add and save a provider","Add and save a model","Select Use model"),
              "完整走一遍" if z else "Full walkthrough",foot="跟着做一次" if z else "Follow along")
    else:
        raise KeyError(op)


def local(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    name="Ollama"
    def show(view,look):
        return Camera(c,key(s,"studio",view),look)
    if op=="signin":
        command(c,s,"通过本机登录" if z else "Sign in on this computer",[(SIGN_IN,"")],
                "在浏览器中登录订阅账号" if z else "Finish signing in with your subscription account.",
                emphasis=(0,"signin"),copy="Ollama Cloud")
    elif op=="proxy":
        spread(c,s,"让本机服务转发" if z else "Through the local server",[
            ("服务地址" if z else "Base URL",LOCAL),
            ("API 密钥" if z else "API key","留空" if z else "Leave blank"),
            ("模型 ID" if z else "Model ID",CLOUD_ID)],2,small="Ollama Cloud")
    elif op=="pair":
        # Matched columns are more legible than asking a viewer to hold
        # two addresses, key rules and name suffixes in working memory.
        label(c,"选一组配置" if z else "Pick one setup",96,247,71,725,INK)
        label(c,"Ollama Cloud",1818,240,31,640,BLUE,align=1.)
        for i,(tag,auth,host,model) in enumerate([
                ("直接连云端" if z else "Direct cloud","API Key",ROUTES["cloud"]["base"],ROUTES["cloud"]["model"]),
                ("通过本机服务" if z else "Through the app","ollama signin",LOCAL,CLOUD_ID)]):
            x=97+i*875
            panel(c,s,(x,308,841.,551.),47.,warm=bool(i))
            label(c,tag,x+61,413,50,690,INK)
            label(c,auth,x+63,505,35,540,BLUE)
            mono(c,host,x+61,625,41,724,DIM)
            tw=mono(c,model,x+61,752,49,710,INK)
            guide(c,"line",(x+61,776,tw,6),t,.69+i*.48*d,.96,i,size=5.8)
    elif op=="install":
        folio(c,s,name,"ollama.com/download",
              ("选择操作系统","下载并安装","启动 Ollama") if z else
              ("Choose your OS","Download and install","Launch Ollama"),
              "在本地运行" if z else "Run locally",foot="本地模型" if z else "Local models")
    elif op=="pull":
        command(c,s,"下载模型" if z else "Download the model",[(PULL,"")],
                "千问 3    /    40 亿参数    /    支持工具调用" if z else
                "Qwen 3    /    4 billion parameters    /    Tool support",
                emphasis=(0,LOCAL_ID),copy="Ollama")
    elif op=="list":
        command(c,s,"复制第一列的完整名称" if z else "Copy the full name",[(PICK,LOCAL_ID)],
                "NAME 列    /    保留冒号和规格" if z else "NAME column    /    Keep the colon and size",
                copy="Ollama    /    NAME")
        guide(c,"ring",(214.,525.,266.,88.),t,d*.54,.95,1,size=5.5)
    elif op=="channel":
        section(c,s,name,"添加渠道" if z else "Add provider","studio","openai-completions",
                "本地服务" if z else "Local server")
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
        section(c,s,name,"服务地址" if z else "Base URL",LOCAL,
                "端口   11434" if z else "Port   11434","HTTP    /    v1")
        mid=.34*d
        cam=show("name" if t<mid else "channel",track(DEFAULT,ENDPOINT,step(.13,1.42,t)))
        if t<mid:
            cam.tap("base_url",t,mid-.14,.16)
        else:
            cam.underline("base_url",t,171,mid+.61,.92)
    elif op=="empty":
        section(c,s,name,"密钥留空" if z else "Leave it blank",
                "保存渠道" if z else "Save provider","再添加模型" if z else "Then add a model.")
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
                "文字输入、输出和工具调用" if z else "Text in, text out and tools")
        a,b=d*.268,d*.94
        v=track(WHOLE,MODEL,step(-.19,a-.61,t))
        v=track(v,CAPS,step(.39*d,.62*d,t))
        v=track(v,WHOLE,step(.69*d,b-.68,t))
        cam=show("empty" if t<a else "deployed" if t<b else "added",v)
        if t<a:
            cam.tap("id",t,a-.11,.12)
        elif t<d*.49:
            cam.underline("id",t,71.,a+.18,.75)
        elif t<b-.91:
            cam.circle("tools",t,d*.54,.79,variant=2)
        elif t<b:
            cam.tap("Save",t,b-.1)
    elif op=="active":
        section(c,s,name,"设为主模型" if z else "Use model","studio/"+LOCAL_ID,
                "保持 Ollama 运行" if z else "Leave Ollama running.")
        mid=.34*d
        v=track(WHOLE,CHOOSE,step(.04,mid-.66,t))
        v=track(v,WHOLE,step(d*.685,d*.96,t))
        cam=show("added" if t<mid else "active",v)
        if t<mid:
            cam.tap("Use",t,mid-.15)
        elif t<d*.78:
            selection(c,s,cam,mid+.47)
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
            editor_insert(c,s,"hello","发送第一条消息" if z else "Send your first message",
                          "请它用 show 显示结果" if z else "Ask it to display the result with show",when=.37)
            return
        # Continue from the exact previous draft, then let it fold away
        # after Send. An empty frame must never stand in for a reply.
        label(c,"发送第一条消息" if z else "Send your first message",960.,292,70,717,INK,align=.5,cap=1642)
        at=d*.384
        a=step(at+.13,at+.68,t)
        editor(c,s,"hello",(141.+a*167,380.+a*150,1638.-334*a,(1638.-334*a)*640/3120),1-a)
        x,y=1605.,539.
        tip=travel((1129,688),(x,y),(t-at+1.47)/1.39,-80)
        pointer(c,*tip,t,2.18,1-step(.05,.145,abs(t-at)),step(at-1.69,at-1.09,t)*(1-a))
        click(c,x,y,t-at)
        label(c,"Enter    /    点击箭头" if z else "Enter    /    Click the arrow",960,827,43,618,BLUE,
              1.-a,align=.5)
        if a:
            label(c,"等待结果卡片" if z else "Wait for the result card",960,579,68,683,INK,a,align=.5)
            for i in range(3):
                c.drawCircle(923+i*37,652+9*sin(5.4*t-i),8,paint([BLUE,TEAL,VIOLET][i],a))
    elif op=="reply":
        response=plate(s.lang+"/reply")
        label(c,"收到第一条回复" if z else "Your first reply",
              960.,282.,75,727,INK,align=.5,cap=1590.)
        p=step(-.21,1.19,t)
        w=1385.+135*p
        h=w*response.height()/response.width()
        rect=R(960.-w/2,563.-h/2+(1-p)*120,w,h)
        c.drawImageRect(response,rect,SAMPLE,paint(PAPER,p))
        label(c,"工具调用成功" if z else "The tool call worked",965.,862.,42,626,TEAL,
              step(1.31,2.12,t),align=.5)
        guide(c,"check",(778 if z else 693,818,48,41),t,1.75,.77,size=6.2)
    elif op=="cli":
        command(c,s,"列出模型" if z else "List your models",[("ch models","studio/"+LOCAL_ID)],
                "从返回的 JSON 里，找到 models 下的完整名称" if z else
                "In the JSON result, look for the full name under models.",
                copy="取自返回的模型列表" if z else "Excerpt from the model list")
    elif op=="choose":
        from notes import agent_call
        src=agent_call()
        command(c,s,"命令行选择模型" if z else "Select a model in the terminal",[(src,"OK")],
                "渠道 ID / 模型 ID    ·    把示例换成你自己的模型" if z else
                "Provider ID / Model ID    ·    Replace the example with your own model",
                emphasis=(0,"studio/"+LOCAL_ID),copy="返回的 message 字段" if z else "The message field")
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
                "Ollama    /    "+LOCAL,copy="Ollama    /    NAME")
    else:
        raise KeyError(op)


def draw(c,s,kind,op):
    {"setup":setup,"local":local,"finish":finish}[kind](c,s,op)
