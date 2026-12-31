"""An agent installation first. Then two self-service routes to the same check."""
import skia as sk

from art import (BLUE, DIM, INK, PAPER, R, SAMPLE, TEAL, VIOLET, box, clamp,
                 grad, label, lerp, paint, photo, pointer, step, width)
from board import command, editor_insert, folio, mono, panel, spread
from guidebook import (CHECK, EXPORT, FALLBACK, NPM, PROJECT, RELEASES, REQUEST,
                       RESULTS, SKILL, TEACH, UNIX, UNIX_PATH, WIN, WIN_PATH)
from ink import click, guide, travel
from stage import editor, section


def page(c,s,copy=False):
    """An excerpt from the README with a reproducible multiline selection.

    Wrap at URL path boundaries. Every visible character in the prompt
    still comes from the line in the repository, including the full link.
    """
    z,t,d=s.zh,s.sec,s.duration
    heading="让 Agent 代为安装" if z else "Let an agent install it"
    chunks=["Read ", SKILL[:SKILL.index("/MoYe")], SKILL[SKILL.index("/MoYe"):SKILL.index("/.agents")],
            SKILL[SKILL.index("/.agents"):], " and install or update CyberHand for me."]
    assert "".join(chunks)==REQUEST
    lines=[chunks[0]+chunks[1],chunks[2]+"/",chunks[3][1:],chunks[4].strip()]
    x,y,w,h=panel(c,s,(98.,165.,1722.,718.),47.)
    label(c,PROJECT,x+68,y+86,36,630,BLUE)
    label(c,"README.md" if z else "README.en.md",x+w-69,y+83,28,570,DIM,align=1)
    c.drawLine(x+68,y+125,x+w-68,y+125,paint(DIM,.24,1.5))
    label(c,heading,x+68,y+226,61,690,INK)
    left=x+71
    top=y+285
    box(c,left,top,w-142,365,28,0xdeeafb,.69)
    if not copy:
        guide(c,"line",(x+65,y+248,width(heading,61,690),6.),t,d*.32,1.06,1,size=5.8)
    # The translucent selection travels along the content, then the same
    # text can be copied from the lesson beneath the player.
    for i,row in enumerate(lines):
        xx=left+42
        yy=top+76+76*i
        f=clamp((t-.47)/max(1.,d*.4)*4-i) if copy else 0.
        measure=mono(c,row,xx,yy,42.,w-255,BLUE if i<3 else INK,0.)
        if f>0:
            box(c,xx-6,yy-48,f*(measure+17),64,10,0x427af2,.19)
        mono(c,row,xx,yy,42.,w-255,0x17439d if i<3 else INK,1.)
        if copy and (0<f<1 or (i==3 and f==1)):
            pos=(xx+f*measure+1,yy+2)
            pointer(c,*pos,t,1.87,.9,1.-step(d*.52,d*.69,t))
    if copy:
        tag="发给你的 Agent" if z else "Send to your agent"
        a=step(d*.45,d*.65,t)
        label(c,tag,1743,386,36,645,BLUE,a,1.,548)
        guide(c,"check",(1650,740,62,57),t,d*.69,.67,3,size=7.)


def results(c,s,step_name):
    check=step_name in ("verify","success")
    data=[(key,RESULTS[key]) for key in
          (["ch --version","chh --version"] if check else ["node --version","npm --version"])]
    z=s.zh
    active=step_name!="success"
    title=("核对两个程序" if z else "Check both programs") if check else (
        "检查 Node.js 和 npm" if z else "Check Node.js and npm")
    if not active:
        title="安装好了" if z else "Both programs are installed"
    command(c,s,title,data,enter=active,delay=.35)
    if not active:
        # The color change is a line drawn beneath real output, never a
        # substitute success message or a made-up package version.
        for i,name in enumerate(["cyberhand","cyberhand-harness"]):
            guide(c,"line",(234.,509.+245*i+15,len(name)*22.8,6.),s.sec,.42+2.5*i,.78,i,
                  tip=s.sec<1.45+2.5*i,size=5.1,lift=.03)


def teach(c,s,tutor):
    z,t,d=s.zh,s.sec,s.duration
    if tutor:
        label(c,"Skill 就是最好的教程" if z else "The skill is the best tutorial",
              960,276,75,723,INK,align=.5,cap=1515.)
        words=TEACH[s.lang]
        a,b=words.split("。",1) if z else words.split(". ",1)
        panel(c,s,(201.,372.,1518.,403.),54)
        label(c,"发给助手" if z else "Ask your agent",287,466,34,620,BLUE)
        label(c,a+("。" if z else "."),286,583,53,617,INK,cap=1332)
        w=label(c,b,287,685,45,532,DIM,cap=1312)
        guide(c,"line",(282,705,w,6),t,d*.52,1.02,1,size=6.)
        return
    folio(c,s,"cyberhand-install","SKILL.md",
          ("安装或更新","检查命令和版本","解决找不到命令的问题") if z else
          ("Install or update","Check both commands","Fix a missing command"),
          "打开安装指南" if z else "Open the skill",foot="项目里的安装指南" if z else "In the repository")

def parts(c,s,end=False):
    z,t,d=s.zh,s.sec,s.duration
    label(c,("一次装好两个程序" if end else "先分清这两个名字") if z else
          ("One install, two programs" if end else "Meet the two programs"),
          97,258,69,720,INK,cap=1558)
    for i,(name,role,desc) in enumerate([
            ("ch","命令行" if z else "Terminal","cyberhand"),
            ("chh","桌面浮窗" if z else "Floating window","cyberhand-harness")]):
        x=95+895*i
        y=342+24*(1-step(-.2+.18*i,1.+.18*i,t))
        panel(c,s,(x,y,834,474),51,warm=bool(i))
        label(c,name,x+59,y+147,117,740,INK)
        label(c,role,x+767,y+127,40,590,BLUE,align=1.,cap=447)
        label(c,desc,x+66,y+224,33,580,DIM)
        if not i:
            box(c,x+48,y+298,729,114,26,0xd9ebff,.61)
            label(c,"›",x+84,y+376,54,600,BLUE)
            mono(c,"ch --version",x+145,y+371,40,alpha=.98,fraction=step(.59,1.78,t))
        else:
            editor(c,s,"welcome",(x+14,y+277,806,806*640/3120))
        start=d*(.17+.44*i)
        guide(c,"line",(x+62,y+176,width(name,117,740)-3,6),t,start,.69,
              4-i,tip=t<start+1.93,size=6.)
    if end:
        label(c,"按系统与处理器自动选择" if z else "Matched to your OS and CPU",
              960,895,34,547,DIM,align=.5)


def keyboard(c,s):
    z=s.zh
    label(c,"随时唤出浮窗" if z else "Bring the window back",
          95,253,70,715,INK,cap=1570.)
    frames=[("Windows  /  X11","Alt"),("macOS","Option")]
    for i,(name,mod) in enumerate(frames):
        y=333+i*272
        at=1.04+i*s.duration*.45
        panel(c,s,(100,y,1717,228),47.)
        label(c,name,166,y+132,48,640,INK)
        for j,key in enumerate((mod,"X")):
            x=1174+365*j
            h=step(at-.3,at,s.sec)*(1-step(at+.63,at+1.2,s.sec))
            box(c,x,y+57,206,134,27,0x4262ad,.19)
            box(c,x,y+47+h*8,206,134,27,PAPER,.92)
            box(c,x,y+47+h*8,206,134,27,BLUE,h*.17)
            label(c,key,x+103,y+132+h*8,47,616,INK,align=.5)
        label(c,"+",1457,y+133,50,556,DIM,align=.5)
        guide(c,"line",(1173,y+198,551,7),s.sec,at,.74,i,size=5.9,lift=.57)


def draw(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    intro=s.row["shot"].startswith("open:")
    if intro:
        if op=="agent":
            folio(c,s,"01","Agent",("读取网页","运行本地命令","帮你安装 CyberHand") if z else
                  ("Read web pages","Run local commands","Install CyberHand"),
                  "已有助手" if z else "Use your agent",foot="第一种方法" if z else "Method one")
        elif op in ("copy","paste"):
            page(c,s,op=="paste")
        elif op=="verify":
            results(c,s,"verify")
        elif op in ("tutor","skill"):
            teach(c,s,op=="tutor")
        elif op=="learn":
            editor_insert(c,s,"learn","也可以让 CyberHand 教你" if z else "Let CyberHand teach you",
                          "配好模型后，直接在浮窗里提问" if z else "Ask in the floating window after setup")
        elif op=="lesson":
            spread(c,s,"接下来，从这里开始" if z else "Choose where to start",[
                ("第一次安装" if z else "New here","手动安装" if z else "Install the programs"),
                ("已经装好" if z else "Already installed","接入模型" if z else "Connect a model"),
                ("已经配置好" if z else "Model ready","发送第一条消息" if z else "Send your first message"),
            ],1,small="按章节跳转" if z else "Jump by chapter")
        else:
            raise KeyError(op)
        return
    if op in ("parts","result"):
        parts(c,s,op=="result")
    elif op=="terminal":
        spread(c,s,"打开终端" if z else "Open a terminal",[
            ("Windows","开始菜单    /    搜索「终端」" if z else "Start menu    /    Search for Terminal"),
            ("macOS","聚焦搜索    /    终端" if z else "Spotlight    /    Terminal"),
            ("Linux","应用菜单    /    终端" if z else "Applications    /    Terminal")])
    elif op in ("versions","verify","success"):
        results(c,s,op)
    elif op=="node":
        folio(c,s,"Node.js","nodejs.org",("下载 LTS 版","按系统提示安装","重开终端，再查版本") if z else
              ("Download the LTS build","Install it","Reopen your terminal"),
              "安装 npm" if z else "Get npm",foot="长期支持版" if z else "Long-term support")
    elif op=="choice":
        spread(c,s,"选一种方法" if z else "Choose one method",[
            ("有 npm" if z else "Have npm","继续看这一节" if z else "Continue with this chapter"),
            ("没有 npm" if z else "No npm","下一节    /    官方脚本" if z else "Next chapter    /    Release scripts")],1)
    elif op in ("install","policy"):
        policy=op=="policy"
        title=("PowerShell 禁止运行脚本" if z else "PowerShell blocks the script") if policy else (
            "复制完整命令" if z else "Copy the entire command")
        note=("只把开头换成 npm.cmd" if z else "Change only the first word to npm.cmd") if policy else (
            "粘贴，按 Enter，等终端重新出现提示符" if z else "Paste it, press Enter and wait for the prompt to return")
        command(c,s,title,[(FALLBACK if policy else NPM,"")],note,
                emphasis=(0,"npm.cmd" if policy else "--allow-scripts=cyberhand"),copy="PowerShell" if policy else "npm")
    elif op=="skip":
        folio(c,s,"npm","ch   +   chh",("跳过官方脚本","检查安装和启动") if z else
              ("Skip release scripts","Check the install"),
              "下一步" if z else "Next step",1,foot="按章节跳转" if z else "Chapter list")
    elif op=="systems":
        spread(c,s,"选择官方安装脚本" if z else "Choose a release script",[
            ("Windows   ·   x64","install.ps1"),
            ("macOS 14+   ·   Apple Silicon / Intel","install.sh"),
            ("Linux   ·   x64  glibc","install.sh")],columns=940,terminal=True)
    elif op=="release":
        spread(c,s,"发布页" if z else "Release assets",[
            ("GitHub",RELEASES),
            ("Windows","install.ps1"),
            ("macOS  /  Linux","install.sh")],focus=0,columns=487,terminal=True,
            small="下载后先检查脚本" if z else "Read the script first")
    elif op=="folder":
        spread(c,s,"在脚本所在文件夹打开终端" if z else "Open a terminal in the script folder",[
            ("Windows","PowerShell    /    Get-Item .\\install.ps1"),
            ("macOS  /  Linux","Terminal    /    ls ./install.sh")],small="只选一条" if z else "Choose one",terminal=True)
    elif op=="win":
        command(c,s,"安装两个程序" if z else "Install both programs",[(WIN,"")],
                "安装位置    "+WIN_PATH if z else "Install folder    "+WIN_PATH,
                emphasis=(0,r'$HOME\.local\bin'),copy="Windows    /    PowerShell")
    elif op=="unix":
        command(c,s,"安装两个程序" if z else "Install both programs",[(UNIX,"")],
                "安装位置    "+UNIX_PATH if z else "Install folder    "+UNIX_PATH,
                emphasis=(0,"both"),copy="macOS    /    Linux")
    elif op=="path":
        spread(c,s,"把安装目录加入 PATH" if z else "Add the folder to PATH",[
            ("Windows",WIN_PATH),("macOS  /  Linux",UNIX_PATH)],terminal=True)
    elif op=="winpath":
        spread(c,s,"Windows 用户变量" if z else "Windows user variables",[
            ("开始菜单" if z else "Start","编辑账户的环境变量" if z else "Edit environment variables for your account"),
            ("用户变量" if z else "User variables","Path    /    新建" if z else "Path    /    New"),
            ("安装目录" if z else "Install folder",WIN_PATH)],2,small="确定后重开终端" if z else "Click OK and reopen Terminal")
    elif op=="unixpath":
        command(c,s,"当前终端生效" if z else "Update the current shell",[(EXPORT,"")],
                ("长期生效，把这一行写进启动文件，例如 ~/.zshrc 或 ~/.bashrc" if z else
                 "For future sessions, add this line to your shell profile, e.g. ~/.zshrc or ~/.bashrc"),
                emphasis=(0,UNIX_PATH),copy="macOS    /    Linux")
    elif op=="fix":
        spread(c,s,"找不到命令" if z else "Command not found",[
            ("先试这一步" if z else "Start here","重开终端" if z else "Reopen the terminal"),
            ("PowerShell","Get-Command ch, chh"),
            ("macOS  /  Linux","command -v ch chh")],0,small="检查安装目录和 PATH" if z else "Check the install folder and PATH")
    elif op=="start":
        # Scale down the command, then let the native editor rise into view.
        a=step(d*.23,d*.49,t)
        label(c,"启动桌面浮窗" if z else "Launch the floating window",100,259,70,718,INK)
        panel(c,s,(100.,344.,1710.,199.),44.)
        label(c,"›",164,469,65,577,BLUE)
        mono(c,"chh",238,463,63.,fraction=step(.34,1.23,t),caret=t<1.5)
        label(c,"Enter",1713,457,38,623,TEAL,step(1.,1.52,t),align=1.)
        editor(c,s,"welcome",(176,568+74*(1-a),1568,1568*640/3120),a)
        guide(c,"ring",(252,637,1415,185),t,d*.6,1.1,2,size=5.4)
    elif op=="mac":
        spread(c,s,"隐私与安全性" if z else "Privacy and Security",[
            ("屏幕录制" if z else "Screen Recording","让应用看屏幕" if z else "See the screen"),
            ("辅助功能" if z else "Accessibility","让应用操作电脑" if z else "Control the computer")],
            small="macOS    /    系统设置" if z else "macOS    /    System Settings",columns=750.)
    elif op=="wayland":
        spread(c,s,"屏幕共享" if z else "Screen sharing",[
            ("需要看屏幕" if z else "Screen tasks","按提示选择要共享的屏幕" if z else "Choose a screen when prompted"),
            ("文字对话" if z else "Text chat","可以先跳过" if z else "Skip sharing for now")],
            1,small="Wayland")
    elif op=="keys":
        keyboard(c,s)
    elif op=="tray":
        command(c,s,"再次打开浮窗" if z else "Bring the window back",[("chh","")],
                "点托盘图标，或重新运行这条命令" if z else "Click the tray icon or run the command again.",
                copy="Wayland")
    else:
        raise KeyError(op)
