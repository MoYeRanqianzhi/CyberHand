"""Provider close-ups. One camera follows live geometry across both languages."""

from course import CATALOG, ROUTES
from board import folio, panel, spread
from guidebook import (BEIJING, CHINA_CODING, GO_KEY, PATHS, SINGAPORE, STEPS)
from art import INK, DIM, clamp, label, pointer, step, width
from stage import Camera, track, field, section
from ink import click, guide, travel

WHOLE=(530.,362.,1.)
TOP=(631.,180.,1.37)
ENDPOINT=(552.,227.,1.71)
CREDENTIAL=(532.,319.,1.83)
SESSION=(525.,479.,1.91)
MODEL=(507.,184.,1.85)
API_CODES={"openai-responses":"Responses", "anthropic-messages":"Messages",
           "openai-completions":"Chat Completions"}


def key(scene,route,view):
    return scene.lang+"/"+route+"-"+view


def stamp(c, t, x=1500.,y=641.,z=True):
    """Separate pen lifts for 必填 and the cursive Go! in the English cut.

    Coordinates are authored in pen order. Offset the three small ticks
    rather than mirroring them. Use short spline strokes even for a radical.
    """
    from ink import stroke, handwriting
    lines=handwriting(z)
    total=sum(p[-1]+7 for p in lines)
    progress=step(0.,1.49,t)
    balance=progress*total
    c.save()
    c.translate(x,y)
    c.rotate(-7.)
    end=(0.,0.)
    for line in lines:
        if balance < 0.:
            break
        end=stroke(c,line,clamp(balance/line[-1]),5.7,t,1.,143.,73.)
        balance-=line[-1]+7
    if 0. < progress and t<2.32:
        pointer(c,*end,t,1.7,.8,1.-step(1.66,2.26,t))
    c.restore()


def go(c,s,op):
    """What makes Go different is best taught in the actual provider field."""
    t,z=s.sec,s.zh
    at=s.duration
    def show(state,view):
        return Camera(c,key(s,"go",state),view)
    name="OpenCode Go"
    if op=="card":
        portal(c,s,"go","选对工作区" if z else "Choose your\nworkspace")
    elif op=="access":
        folio(c,s,name,"opencode.ai",
              ("头像菜单","API Keys","创建并复制密钥") if z else
              ("Account menu","API keys","Create and copy a key"),
              "创建密钥" if z else "Create a key")
    elif op=="address":
        section(c,s,name,"添加渠道" if z else "Add provider","go",
                "openai-completions")
        a=step(.36,1.69,t)
        v=track(track(WHOLE,TOP,a),ENDPOINT,step(at*.59,at*.83,t))
        cam=show("blank" if t<1.05 else "name" if t<1.95 else "menu" if t<3.10 else "address",v)
        if t<1.95:
            cam.tap("id",t,.86,.10,fade=True)
        elif t<3.10:
            cam.tap("Pick(0)",t,2.8,.32,fade=False)
        else:
            cam.underline("base_url",t,275.,max(3.14,at*.67),.93)
    elif op=="path":
        section(c,s,name,"订阅地址" if z else "Go endpoint","/inference/go/")
        cam=show("address",track(ENDPOINT,(509.,238.,2.36),step(.04,1.1,t)))
        # The product uses a 13 point text face with a 12 point inset.
        # Isolate only the word between slashes in the actual route.
        cam.circle("base_url",t,1.16,.88,26.5,offset=198.,variant=3)
    elif op=="missing":
        section(c,s,name,"保存前" if z else "Before saving",
                "还要填会话请求头" if z else "Set the session header")
        v=track((509.,238.,2.36),CREDENTIAL,step(-.24,.95,t))
        v=track(v,SESSION,step(.33*at,.66*at,t))
        cam=show("address" if t<.8 else "missing",v)
        if t<at*.33:
            cam.tap("secret",t,.67,.15)
        if t>at*.63:
            cam.circle("session_header",t,at*.65,.94,165.,variant=1)
    elif op=="header":
        section(c,s,name,"会话请求头" if z else "Session\nheader",
                GO_KEY,"只填名称" if z else "Enter the name only.")
        # Paste on the second phrase in each language. The English line
        # and the pen path for "Go!" are shorter. Reserve a small rest
        # after the last stroke, then carry its ink into the next shot.
        split=at*(.535 if z else .475)
        pace=(at-split)/3.12
        cam=show("missing" if t<split else "channel",track(SESSION,(482.,478.,2.12),step(0,min(1.42,split*.56),t)))
        x,y,w,h=cam.hit("session_header")
        if t<split:
            guide(c,"ring",(x-15,y-75,246 if z else 407,70),t,split*.12,split*.29,3,tip=t<split-.96,
                  size=5.,opacity=1.-step(split-.4,split,t))
            if t>split-1.:
                cam.tap("session_header",t,split-.18,.115)
        else:
            dt=(t-split)/pace
            cam.underline("session_header",t,125.,split+.16*pace,.78*pace,1,tip=dt<.94)
            at=(x+(376 if z else 490),y-72)
            if .94 <= dt <= 1.33:
                start=(x+140*cam.scale,y+.82*h)
                end=(at[0]+23.,at[1]) if z else (at[0]+46.,at[1]+8.)
                pointer(c,*travel(start,end,(dt-.94)/.39,-28.),t,1.75)
            if dt>1.33:
                stamp(c,dt-1.33,*at,z)
    elif op=="value":
        section(c,s,name,"自动填写" if z else "Automatic ID",
                "每个任务一个标识" if z else "One per task")
        v=track((482.,478.,2.12),WHOLE,step(at*.47,at-.22,t))
        cam=show("channel",v)
        if t<at*.57:
            cam.underline("session_header",t,125.,-.98,.88,1,tip=False)
            x,y,w,h=cam.hit("session_header")
            stamp(c,3.,x+(376 if z else 490),y-72,z)
        if t>at-.91:
            cam.tap("Save",t,at-.1,fade=False)
    elif op=="deployed":
        section(c,s,name,"添加模型" if z else "Add model",ROUTES["go"]["model"],
                "按订阅的模型列表填写" if z else "Copy the model ID\nfrom the Go catalog.")
        cam=show("saved" if t<1.56 else "empty" if t<at*.56 else "deployed",
                 track(WHOLE,MODEL,step(1.57,3.1,t)))
        if t<1.56:
            cam.tap("NewModel",t,1.39,fade=False)
        elif t<at*.56:
            cam.tap("id",t,at*.56-.13,.1)
        else:
            cam.underline("id",t,id_span(ROUTES["go"]["model"]),at*.56+.19,.66,3)
    elif op=="active":
        section(c,s,name,"设为主模型" if z else "Use model","go/"+ROUTES["go"]["model"])
        save_use(c,s,"go")
    else:
        raise KeyError(op)



def show(c,s,route,op):
    """Shortcuts for subscribers who jump straight to their own chapter."""
    if route=="openai":
        openai(c,s,op)
        return
    z,t,d=s.zh,s.sec,s.duration
    r=ROUTES[route]
    base,code,model=r["base"],r["api"],r["model"]
    name=brand(route,z)
    def page(state,view):
        return Camera(c,key(s,route,state),view)
    if op=="card":
        if route=="qwen":
            spread(c,s,"千问订阅入口" if z else "Where to use your Qwen subscription",[
                ("Qwen Chat","Plus / Pro    ·    千问工具登录" if z else "Plus / Pro    ·    Qwen sign-in"),
                ("Token Plan","千问 AI 平台或 QwenCloud" if z else "Qianwen or QwenCloud"),
                ("阿里云百炼" if z else "Model Studio","Token Plan / Coding Plan")],
                columns=655)
        elif route=="cloud":
            spread(c,s,"连接 Ollama Cloud" if z else "Connect to Ollama Cloud",[
                ("直接连云端" if z else "Direct cloud","ollama.com    /    API 密钥" if z else "ollama.com    /    API key"),
                ("通过本机服务" if z else "Through the app","ollama signin")],columns=684)
        else:
            tag={"relay":("准备三项","Three things\nto collect"),"token":("获取套餐密钥","Get a plan key"),
                 "qwencloud":("获取套餐密钥","Get a plan key"),"coding":("核对旧套餐","Check the plan")}.get(route)
            portal(c,s,route,tag[0 if z else 1] if tag else "")
    elif op=="access":
        if route=="cloud":
            folio(c,s,name,"ollama.com/settings/keys",("设置","Keys","创建并复制密钥") if z else
                  ("Settings","Keys","Create and copy a key"),"登录订阅账号" if z else "Sign in first")
        elif route=="qwen":
            folio(c,s,name,"platform.qianwenai.com",STEPS["qwen"][1 if z else 2],
                  "接入 CyberHand" if z else "Connect to\nCyberHand")
        else:
            raise KeyError(route)
    elif op=="types":
        spread(c,s,"按请求路径选协议" if z else "Match the request path",PATHS,terminal=True,
               columns=775)
    elif op=="path":
        spread(c,s,"Anthropic 根地址" if z else "Anthropic base URL",[
            ("服务地址" if z else "Base URL",base),("自动补上" if z else "App adds","/v1/messages"),
            ("请求地址" if z else "Request URL",base+"/v1/messages")],focus=0,terminal=True)
    elif op=="region":
        if route=="bailian":
            spread(c,s,"百炼业务空间地址" if z else "Model Studio workspace URL",[
                ("北京" if z else "Beijing",BEIJING),("新加坡" if z else "Singapore",SINGAPORE)],
                terminal=True,columns=335.)
        elif route=="glm":
            spread(c,s,"智谱国内站服务地址" if z else "Zhipu China endpoints",[
                ("按量计费" if z else "Standard API",base),("Coding Plan",CHINA_CODING)],
                1,terminal=True,columns=468.)
        else:
            raise KeyError(route)
    elif op=="channel" and "other" in r:
        spread(c,s,name+"   ·   "+code,[
            ("国内站" if z else "China",base),
            ("Z.ai" if route=="glm" else ("国际站" if z else "International"),r["other"])],
            terminal=True,columns=533.)
    elif op=="channel":
        # The lens moves in on the actual filled address. Keep a second,
        # large unbroken string in a glass strip for long domains.
        # Keep the exact provider ID near its protocol. A viewer arriving
        # here via the chapter list can fill both fields at a glance.
        section(c,s,name,"添加渠道" if z else "Add provider",code,
                ("渠道 ID    " if z else "Provider ID    ")+route)
        rect=(678.,154.,1155.,542.)
        view=track((636.,240.,1.14),(653.,237.,1.67),step(.03,d*.43,t))
        # For Claude the spoken instruction names the third option.
        # Keep the actual menu visible until the pen reaches it.
        pick=route=="claude" and t<d*.545
        if pick:
            cam=Camera(c,key(s,route,"menu"),track(DEFAULT,MENU,step(.12,d*.25,t)),rect)
        else:
            cam=Camera(c,key(s,route,"channel"),view,rect)
        # Real rendering remains legible above the enlarged copy string.
        strip=panel(c,s,(677.,726.,1156.,176.),32)
        label(c,"服务地址" if z else "Base URL",724,782,26,584,DIM)
        tw=label(c,base,724.,850.,38,617,INK,cap=1053.)
        token={"relay":"/api/", "coding":"coding.", "qwen":"qianwenaiapi","qwencloud":"qwencloudapi",
               "token":"cn-beijing","bailian":"compatible-mode"}.get(route)
        if token:
            p=base.index(token)
            scale=tw/width(base,38,617)
            left=724.+width(base[:p],38,617)*scale
            length=width(token,38,617)*scale
        else:
            left,length=724.,tw
        if pick:
            cam.tap("Pick(2)",t,d*.545-.12,.26,origin=cam.point(876,146))
        elif route!="claude" and t<d*.51:
            cam.circle("api",t,d*.20,.75,178,variant=2,opacity=1-step(d*.41,d*.51,t))
        guide(c,"line",(left,870.,length,5),t,d*.64,.8,s.seed%5,size=5.6)
    elif op=="deployed":
        more={
            "relay":("保留斜杠两边的内容","Keep both sides of the slash."),
            "claude":("注意版本之间的连字符","Keep the dashes."),
            "minimax":("保留大小写","Keep the original case."),
            "kimi":("保留小数点和短横线","Keep the dot and dashes."),
            "bailian":("选择当前地域支持的模型","Check the regional catalog."),
            "cloud":("直连云端，末尾不加 :cloud","Direct API, no :cloud suffix."),
            "mimo":("按列表使用小写","Use lowercase."),
        }.get(route,("",""))
        section(c,s,name,"添加模型" if z else "Add model",model,more[0 if z else 1])
        # Dual-region chapters also reveal the corresponding native
        # provider before the model form, because the previous beat was
        # a comparison of domains.
        start=.23*d if "other" in r else 0.
        if t<start:
            page("channel",DEFAULT)
        else:
            cam=page("deployed",track(DEFAULT,IDENTITY,step(start-.15,start+min(1.18,(d-start)*.41),t)))
            cam.underline("id",t,id_span(model),start+(d-start)*.43,min(.9,(d-start)*.35),s.seed%4)
    elif op=="done":
        more={
            "bailian":("订阅请用套餐地址和密钥","Plan users need a plan key\nand a matching address."),
            "relay":("只用信任的中转站","Use a gateway you trust."),
            "token":("自动化调用走按量计费","Use pay as you go for scripts."),
            "kimi":("开发者平台单独计费","The developer API\nhas separate billing."),
            "qwen":("用浮窗交互提问","Use the plan interactively."),
        }.get(route,("",""))
        section(c,s,name,"设为主模型" if z else "Use model",route+"/"+model,more[0 if z else 1])
        save_use(c,s,route)
    else:
        raise KeyError((route,op))



# Fixed editorial lenses in product points. Taps always use hit rectangles,
# even when the corresponding English label is longer than the Chinese one.
CHOOSE=(836.,236.,2.03)
IDENTITY=(494.,168.,1.99)
CLOSE_SAVE=(827.,539.,1.86)
# Include the entire ID, the four file inputs and the tool toggle.
CAPS=(528.,276.,2.04)
MENU=(816.,250.,1.82)
DEFAULT=(657.,216.,1.40)


def brand(route,z):
    r=CATALOG[route]
    return r["name"] if z else r.get("en",r["name"])


def portal(c,s,route,tag=""):
    host,zh,en=STEPS[route]
    folio(c,s,brand(route,s.zh),host,zh if s.zh else en,tag)


def selection(c,s,cam,start=.67):
    # The selected status badge replaces the button. Its label isn't a
    # click target, so use the saved button's coordinates, not a hit on
    # the new page. The native badge starts two units inside the button.
    t,z=s.sec,s.zh
    added=cam.key.removesuffix("-active")+"-added"
    x,y,w,h=field(added,"Use")
    # Some chapters compress both Save and Use into the end of a single
    # shot. Finish the ring before the cut even in that shorter tail.
    stroke=min(.92,s.duration-start-.18)
    if stroke<.43:
        raise ValueError("Leave time to mark the selected model: "+s.row["id"])
    guide(c,"ring",cam.coords((x-5,y-5,92 if z else 65,h+10.)),
          t,start,stroke,variant=3,size=5.2)


def id_span(model):
    # The native provider editor uses a proportional UI font. Keep the
    # pen stroke close to the text, even for a vendor/name route.
    return min(280.,sum(4.1 if ch in "il1.:" else 7.9 if ch.isupper() or ch in "mw" else 6.9
                        for ch in model))


def final_form(route):
    # Each successful click is photographed before continuing to Save.
    # Reusing "deployed" would briefly uncheck the new inputs on camera.
    extra=CATALOG[route]["input"][1:]
    return extra[-1] if extra else "deployed"


def inputs(c,s,route):
    """Click the actual Input row, preserving a visible pause after each hit.

    The lens rests before any selection changes. The native snapshots on
    both sides of the cut come from the same live draft in course_catalog.
    The sweep never visits Output or the two realtime controls.
    """
    t,d,z=s.sec,s.duration,s.zh
    r=CATALOG[route]
    choices=r["input"][1:]
    names={"image":("图片","Image"),"audio":("音频","Audio"),"video":("视频","Video")}
    extra=("、" if z else "  ·  ").join(names[m][0 if z else 1] for m in choices)
    note=("按中转接口勾选" if z else "Check the gateway catalog.") if route=="relay" else (
          "看截图时勾选" if z else "Enable for screenshots.") if route=="deepseek" else ""
    section(c,s,brand(route,z),"输入模态" if z else "Model inputs",extra,note)
    # Keep the right edge of Video inside the crop in both languages.
    # The default Text entry and the left row headings stay in view.
    start=CAPS if route=="openai" else IDENTITY
    view=track(start,CAPS,step(-.15,min(.93,d*s.row["clicks_"+s.lang][0]-.33),t))
    # Independent marks from the two performances place the cursor at
    # the name of the input as spoken. The player exports those same
    # marks to stay on the matching switch during a language change.
    fractions=s.row["clicks_"+s.lang]
    times=[p*d for p in fractions]
    count=sum(t>=at for at in times)
    state=choices[count-1] if count else "deployed"
    cam=Camera(c,key(s,route,state),view)
    def action(m):
        return f'Toggle("input", "{m}")'
    for i,(mode,at) in enumerate(zip(choices,times,strict=True)):
        x,y,w,h=cam.hit(action(mode))
        # Stop the cursor over the checkbox. It leaves the word visible
        # and traverses skipped choices without ever activating them.
        pos=(x+min(29.,w*.17),y+h*.52)
        if i==0:
            origin=(x-99.,y+119.)
        else:
            ox,oy,ow,oh=cam.hit(action(choices[i-1]))
            origin=(ox+min(29.,ow*.17),oy+oh*.52)
        # Give each click an exclusive handoff frame. Stay on the last
        # switch until the next approach actually starts. Independent
        # fade-in windows would leave a hole or duplicate the cursor.
        start=max(at-.70,times[i-1]+.165) if i else at-.7
        end=max(times[i+1]-.70,at+.165) if i+1<len(times) else d
        if start<=t<end:
            p=travel(origin,pos,clamp((t-start)/(at-.035-start)),-22.)
            fade=step(times[0]-.70,times[0]-.45,t)*(1-step(times[-1]+.15,times[-1]+.48,t))
            pointer(c,*p,t,1.87,1.-step(.025,.17,abs(t-at)),fade)
        click(c,*pos,t-at)
        # A short mark lands directly underneath each chosen input. It
        # stays within the narrow gap above the next native row.
        guide(c,"line",(x+7.,y+h+6.,w-14.,2.),t,at+.095,.43,i,tip=False,size=4.2)
    if t>times[-1]+.34 and d-times[-1]>1.14:
        # Highlight the switch on the right, not just the label. Leave
        # enough time for the entire mark before moving down to Save.
        cam.circle("tools",t,times[-1]+.54,min(.72,d-times[-1]-.64),
                   variant=2,tip=False,opacity=.85)


def save_use(c,s,route,origin=CAPS,finish=True):
    """Show *both* actions. A saved model has not yet been selected."""
    t,d=s.sec,s.duration
    a,b=d*.326,d*(.685 if finish else .917)
    begin=step(-.15,a-.54,t)
    view=track(origin,CLOSE_SAVE,begin)
    if t>=a:
        view=track(WHOLE,CHOOSE,step(a+.07,b-.64,t))
    state=final_form(route) if t<a else "added" if t<b else "active"
    cam=Camera(c,key(s,route,state),view)
    if t<a:
        cam.tap("Save",t,a-.095,.65,fade=True)
    elif t<b:
        cam.tap("Use",t,b-.095,.58,fade=True)
    elif finish:
        selection(c,s,cam,b+.34)
    return cam


def openai(c,s,op):
    """The long-form walkthrough is also the reference for concise routes."""
    t,d,z=s.sec,s.duration,s.zh
    r=ROUTES["openai"]
    b,a,m=r["base"],r["api"],r["model"]
    def plate(state,view):
        return Camera(c,key(s,"openai",state),view)
    def title(zh,en,value="",note=""):
        section(c,s,"OpenAI",zh if z else en,value,note)
    if op=="card":
        portal(c,s,"openai","创建密钥" if z else "Create a key")
    elif op=="access":
        spread(c,s,"OpenAI 计费方式" if z else "OpenAI billing",[
            ("ChatGPT","网页和客户端会员" if z else "Chat subscription"),
            ("platform.openai.com","Billing    /    API 账单和额度" if z else "Billing    /    API balance")],
            1,columns=720.)
    elif op=="add":
        title("添加渠道","Add provider","/providers")
        mid=.79*d
        cam=plate("start" if t<mid else "blank",
                  track(WHOLE,(659.,396.,1.76),step(.1,mid-.73,t)) if t<mid else WHOLE)
        if t<mid:
            cam.tap("NewProvider",t,mid-.13,.63,fade=True)
    elif op=="name":
        title("渠道 ID","Provider ID","openai",
              "自己取名，别加斜杠" if z else "A short name without a slash")
        portion=.44*d
        cam=plate("blank" if t<portion else "name",track(WHOLE,IDENTITY,step(-.13,1.23,t)))
        if t<portion:
            cam.tap("id",t,portion-.12,.12)
        else:
            cam.underline("id",t,51,portion+.35,.81,1)
    elif op=="protocol":
        title("默认协议","Default\nprotocol",a)
        mark1=d*.36
        mark2=d*.84
        cam=plate("name" if t<mark1 else "menu" if t<mark2 else "protocol",
                  track(IDENTITY,MENU,step(-.37,mark1-.55,t)))
        if t<mark1:
            cam.tap("api",t,mark1-.11,.9)
        elif t<mark2:
            cam.tap("Pick(1)",t,mark2-.11,.23,origin=cam.point(982.,151.))
        else:
            cam.underline("api",t,112.,mark2+.04,.57,2,tip=False)
    elif op=="address":
        title("服务地址","Base URL",b,"写到 /v1 为止" if z else "Stop at /v1")
        paste=.345*d
        cam=plate("protocol" if t<paste else "address",
                  track(MENU,(477.,225.,2.19),step(-.21,1.42,t)))
        if t<paste:
            cam.tap("base_url",t,paste-.12,.13)
        else:
            cam.underline("base_url",t,159.,paste+.44,.92,2)
    elif op=="channel":
        title("粘贴密钥","Paste the key")
        paste=.515*d
        cam=plate("address" if t<paste else "channel",
                  track((477.,225.,2.19),CREDENTIAL,step(-.21,1.15,t)))
        if t<paste:
            cam.tap("secret",t,paste-.12,.12)
        else:
            cam.circle("secret",t,paste+.31,.87,150,tip=True)
    elif op=="env":
        title("也能用变量名","Use a variable","OPENAI_API_KEY",
              "填变量名，密钥栏留空" if z else "Enter the name.\nLeave the key field empty.")
        mid=.49*d
        cam=plate("address" if t<mid else "variable",
                  track(CREDENTIAL,(486.,374.,2.03),step(0.,1.32,t)))
        if t<mid:
            cam.tap("api_key_env",t,mid-.1,.14)
        else:
            cam.underline("api_key_env",t,116.,mid+.24,.93,2)
    elif op=="save":
        title("保存渠道","Save provider","",
              "已设置的环境变量优先" if z else "A set variable takes priority.")
        when=d-.31
        view=track((486.,374.,2.03),WHOLE,step(.14*d,.555*d,t))
        view=track(view,CLOSE_SAVE,step(.56*d,when-.56,t))
        cam=plate("channel" if t<when else "saved",view if t<when else WHOLE)
        if t<when:
            cam.tap("Save",t,when-.14,.66)
    elif op=="new":
        title("添加模型","Add model","openai")
        when=d*.84
        cam=plate("saved" if t<when else "empty",
                  track(WHOLE,(825.,179.,1.98),step(.04,1.35,t)) if t<when else DEFAULT)
        if t<when:
            cam.tap("NewModel",t,when-.1,.58)
    elif op=="deployed":
        title("模型 ID","Model ID",m,"保留小数点和连字符" if z else "Keep the dots and dashes.")
        mid=.38*d
        cam=plate("empty" if t<mid else "deployed",track(DEFAULT,IDENTITY,step(0.,1.39,t)))
        if t<mid:
            cam.tap("id",t,mid-.11,.14)
        else:
            cam.underline("id",t,id_span(m),mid+.49,.75,1)
    elif op=="tools":
        title("主模型必需","Required for\nthe main model","文字输入和输出" if z else "Text in and out",
              "工具调用" if z else "Tool calling")
        cam=plate(final_form("openai") if s.row["id"]=="help-tools" else "deployed",
                  track(IDENTITY,CAPS,step(-.21,1.15,t)))
        for i,target in enumerate(('Toggle("input", "text")','Toggle("output", "text")','tools')):
            delay=d*(.225+i*.227)
            cam.circle(target,t,delay,.67,variant=i,tip=delay-.48<t<delay+.82)
    elif op=="store":
        title("设为主模型","Use model",m)
        save_use(c,s,"openai",finish=False)
    elif op=="active":
        title("当前主模型","In use","openai/"+m,
              "跳到「发送第一条消息」" if z else "Skip to the first message.")
        cam=plate("active",track(CHOOSE,WHOLE,step(d*.48,d*.93,t)))
        if t<d*.58:
            selection(c,s,cam,.52)
    else:
        raise KeyError(op)
