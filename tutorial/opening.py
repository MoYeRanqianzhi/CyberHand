"""An agent first, then npm, both script options, and the Cargo build."""

from art import (BLUE, DIM, INK, PAPER, TEAL, box, clamp, gloss, label, lerp,
                 paint, pointer, step, width)
from board import command, editor_insert, folio, mono, panel, spread, terminal_font
from guidebook import (AUTO_UNIX, AUTO_WIN, CARGO_ALIASES, CARGO_INSTALL, CARGO_SETUP, CARGO_TOOLS,
                       EXPORT, FALLBACK, NPM, PROJECT, RELEASES, REQUEST, RESULTS, SAMPLE_VERSION,
                       SKILL, TEACH, UNIX, UNIX_PATH, WIN, WIN_PATH)
from ink import guide
from stage import editor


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
        guide(c,"check",(1650,740,62,57),t,d*.66,.6,3,size=7.)


def automatic(c,s,windows):
    """One paste, one Enter. The printed line breaks are soft wraps.

    Keep both sides of the repository name together for the trust check.
    That leaves enough room to show the entire installer path in a large
    fixed pitch. Never insert a platform-specific continuation character.
    """
    z,t,d=s.zh,s.sec,s.duration
    src=AUTO_WIN if windows else AUTO_UNIX
    a,b=src.index("https://"),src.index("/releases/")
    end=src.index(".ps1")+4 if windows else src.index(".sh")+3
    # Retain the quotes in the PowerShell command, including the leading
    # one beside https. Joining the rows must yield the exact copy field.
    split=a-int(windows)
    rows=(src[:split],src[split:b],src[b:])
    assert "".join(rows)==src
    title=("Windows   ·   PowerShell" if windows else "macOS  /  Linux   ·   "+("终端" if z else "Terminal"))
    label(c,title,99,232,68,715,INK,cap=1710)
    x,y,w,h=panel(c,s,(92.,303.,1736.,466.),47.)
    label(c,"›",x+55,y+145,66,585,BLUE)
    font=terminal_font(46)
    cell=font.measureText("M")
    xx=x+139.
    assert cell*max(map(len,rows)) < w-195
    start=.13*d
    speed=step(start,start+.31,t)
    pos=0
    for i,line in enumerate(rows):
        yy=y+137.+109.*i
        # A paste fills every line together. The second and third lines
        # point out the official project and the platform's installer.
        for j,letter in enumerate(line):
            color=BLUE if a<=pos<end else TEAL if pos>=len(src)-4 else INK
            c.drawString(letter,xx+j*cell,yy,font,paint(color,speed))
            pos+=1
    guide(c,"line",(xx+cell*(a-split),y+267,cell*(b-a),5.),t,.285*d,.93,1,
          size=5.3,tip=t<.535*d)
    suffix=src.index("install.")-b
    guide(c,"line",(xx+cell*suffix,y+377,cell*(end-b-suffix),6.),t,.56*d,.76,2,
          size=5.5,tip=t<.76*d)
    label(c,"复制讲义中的一整行" if z else "Copy the complete line from the notes.",
          111,867,38,565,DIM,cap=1310)
    hit=step(d*.77,d*.82,t)*(1.-step(d*.84,d*.91,t))
    box(c,1561,800+hit*6,246,94,25,BLUE,.09+.13*hit)
    label(c,"Enter",1684.,861+hit*6,39,638,BLUE,align=.5)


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
    # The example number is intentionally independent of real releases.
    # This also applies to the optional Node.js and npm prerequisite check.
    label(c,"版本号示例" if z else "Example versions",1759.,239.,33,554,DIM,align=1.)
    if not active:
        # Underline only the two program names. The version is an
        # illustration, independent of the build used for the recording.
        for i,name in enumerate(["cyberhand","cyberhand-harness"]):
            at=.42+i*s.duration*.46
            guide(c,"line",(234.,524.+245*i,len(name)*22.8,6.),s.sec,at,.74,i,
                  tip=s.sec<at+1.,size=5.1,lift=.03)


def teach(c,s,tutor):
    z,t,d=s.zh,s.sec,s.duration
    if tutor:
        label(c,"Skill 就是最好的教程" if z else "The skill is the best tutorial",
              960,276,75,723,INK,align=.5,cap=1515.)
        words=TEACH[s.lang]
        a,b=words.split("。",1) if z else words.split(". ",1)
        panel(c,s,(201.,372.,1518.,403.),54)
        label(c,a+("。" if z else "."),286,539,53,617,INK,cap=1332)
        w=label(c,b,287,652,45,532,DIM,cap=1312)
        guide(c,"line",(282,672,w,6),t,d*.52,1.02,1,size=6.)
        return
    folio(c,s,"cyberhand-install","SKILL.md",
          ("安装或更新","检查命令和版本","解决找不到命令的问题") if z else
          ("Install or update","Check both commands","Fix a missing command"),
          "安装 Skill" if z else "Install skill")


def command_letters(c, word, events, x, y, size, t, *, waiting=.29, hint=0.):
    """Read left to right at the pace of the actual spelled performance.

    A new letter has a short blue highlight. Positions come from the
    complete, fixed-pitch word, so the first h stays still as the second
    appears. Only the extra h retains the accent in the resting picture.
    """
    font=terminal_font(size)
    cell=font.measureText("M")
    pen=x
    for index,(letter,at) in enumerate(zip(word,events,strict=True)):
        reveal=lerp(waiting,1.,step(at-.066,at+.064,t))
        # The next letter starts about a third of a second later. Release
        # the key before that onset, including the two adjacent h sounds.
        lift=step(at-.071,at+.026,t)*(1.-step(at+.091,at+.244,t))
        extra=index==2
        if extra:
            # "One more h" precedes the full spelling in the Chinese edit.
            # Give that first, isolated sound its own visual attack.
            lift=max(lift,hint)
            reveal=max(reveal,hint)
        box(c,pen-.03*cell,y-.868*size,1.06*cell,1.042*size,.155*size,BLUE,.145*lift)
        ink=BLUE if extra else INK
        c.drawString(letter,pen,y-.042*size*lift,font,paint(ink,reveal))
        if not extra and lift:
            c.drawString(letter,pen,y-.042*size*lift,font,paint(BLUE,lift))
        pen+=cell
    return pen-x


def parts(c,s,end=False):
    """Move from the terminal to the window by adding one letter.

    Start with one centered example. Its neighbor enters as the narrator
    introduces a second h. On the installation result shot show the binary
    names once, without replaying the spelling lesson.
    """
    z,t,d=s.zh,s.sec,s.duration
    if end:
        label(c,"一次装好两个程序" if z else "One install, two programs",
              960,234,72,720,INK,align=.5)
    else:
        starts=s.letters
        move=step(s.subs[0][1]-.38,s.subs[0][1]+.43,t)
    for i,(name,role,desc) in enumerate([
            ("ch","命令行" if z else "Terminal","cyberhand"),
            ("chh","桌面浮窗" if z else "Floating window","cyberhand-harness")]):
        x=95.+895.*i
        if end:
            panel(c,s,(x,319.,834.,504.),51,warm=bool(i))
            label(c,role,x+417,432,44,615,BLUE,align=.5)
            label(c,name,x+417,605,140,730,INK,align=.5)
            w=mono(c,desc,x+417-terminal_font(40).measureText(desc)/2,735,40,rgb=DIM)
            at=d*(.17+.43*i)
            guide(c,"line",(x+417-w/2,757,w,6),t,at,.63,4-i,tip=t<at+1.2,size=5.8)
            continue
        if i==1 and not move:
            continue
        x+=(1-move)*(982. if i else 447.5)
        panel(c,s,(x,204.,834.,646.),53,warm=bool(i))
        label(c,role,x+417,326,48,650,INK,align=.5)
        h=180.
        cell=terminal_font(h).measureText("M")
        left=x+417-len(name)*cell*.5
        events=starts[-3:] if i else starts[:2]
        # On the first mention the new h is already shown as a hint,
        # then each character lights up again during the full spelling.
        hint=0.
        if i and z:
            hint=step(starts[2]-.16,starts[2]+.08,t)*(1-step(starts[2]+.28,starts[2]+.61,t))
        command_letters(c,name,events,left,552,h,t,hint=hint)
        if not i:
            box(c,x+48,660,738,119,27,0xd9ebff,.64)
            label(c,"›",x+89,741,58,610,BLUE)
            mono(c,"ch --version",x+155,733,47,fraction=step(events[-1]+.07,events[-1]+.92,t))
            guide(c,"line",(left-2.,592.,2*cell,8.),t,events[-1]+.17,.58,
                  1,tip=t<events[-1]+1.28,size=6.8,lift=.04)
        else:
            editor(c,s,"welcome",(x+8,637,818,818*640/3120))
            guide(c,"line",(left+2*cell,592.,cell,8.),t,events[-1]+.08,.52,4,size=7.6,lift=.21)


def launch_keys(c,s,after):
    """Count the keys, press them to the recorded spelling, then clear the desk.

    Both editions now say the command only once. Bring up the three
    keys before the quicker spelling and press each on its own attack.
    """
    t=s.sec
    leave=step(after-.29,after+.08,t)
    if leave>=1.:
        return
    for i,(letter,at) in enumerate(zip("chh",s.letters,strict=True)):
        arrive=s.lead+(.03,.13,.23)[i]
        fade=step(arrive-.21,arrive+.18,t)
        opacity=fade*(1.-leave)
        if not opacity:
            continue
        press=step(at-.074,at+.035,t)*(1.-step(at+.10,at+.255,t))
        x=960.+(i-1)*202.-84.
        y=642.+(1.-fade)*21.-leave*17.
        # A narrow fixed edge stays put while the key face moves down.
        box(c,x,y+12.,168.,152.,32.,0x375b9c,.29*opacity)
        y+=10.*press
        gloss(c,x,y,168.,152.,32.,opacity,warm=i==2)
        box(c,x,y,168.,152.,32.,BLUE,.17*press*opacity)
        label(c,letter,x+84.,y+105.,83,650,BLUE if i==2 else INK,opacity,align=.5)


def launch(c,s,tray=False):
    """Type chh on three distinct sounds and show the window after Enter."""
    z,t=s.zh,s.sec
    keys=s.letters
    after=keys[-1]+.364
    top="从终端重新打开浮窗" if z else "Reopen from the terminal"
    title=top if tray else ("启动桌面浮窗" if z else "Launch the floating window")
    label(c,title,100,246,70,718,INK,cap=1700)
    panel(c,s,(100.,317.,1710.,225.),46.)
    label(c,"›",165,467,78,577,BLUE)
    n=sum(at<=t for at in keys)
    h=89.
    x=250.
    cell=terminal_font(h).measureText("M")
    command_letters(c,"chh",keys,x,467,h,t,waiting=.82 if tray else 0.)
    if not tray:
        launch_keys(c,s,after)
        box(c,x+n*cell+2,391,4,89,2,BLUE,1-step(after-.15,after,t))
        label(c,"Enter",1705,454,44,623,TEAL,step(after-.21,after+.12,t),align=1.)
        a=step(after+.06,after+.56,t)
    else:
        a=1.
    editor(c,s,"welcome",(176,568+66*(1-a),1568,1568*640/3120),a)
    if tray:
        guide(c,"line",(x+2*cell,492,cell,5),t,keys[-1]-.055,.35,2,size=5.9,lift=.05)
    else:
        # The command does not open a window before Enter. Shorter takes
        # finish their pen stroke faster, keeping the final frame readable.
        start=after+.53
        guide(c,"ring",(252,637,1415,185),t,start,min(.95,s.duration-start-.08),2,size=5.4)


def keyboard(c,s):
    z=s.zh
    label(c,"随时唤出浮窗" if z else "Bring the window back",
          95,253,70,715,INK,cap=1570.)
    frames=[("Windows  /  Linux","Alt"),("macOS","Option")]
    for i,(name,mod) in enumerate(frames):
        y=333+i*272
        at=s.duration*((.325,.684) if z else (.295,.812))[i]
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
        guide(c,"line",(1173,y+198,551,7),s.sec,at,.74,i,
              tip=s.sec<at+1.10,size=5.9,lift=.09)


def cargo(c,s,part):
    """Show common build steps once, with independent OS-specific stops."""
    z,t,d=s.zh,s.sec,s.duration
    if part=="tools":
        command(c,s,"检查 Rust 和 Cargo" if z else "Check Rust and Cargo",
                [(line,"") for line in CARGO_TOOLS],
                "安装 Rust    /    rustup.rs" if z else "Install Rust    /    rustup.rs")
    elif part=="native":
        spread(c,s,"编译前准备" if z else "Before you build",[
            ("编译器" if z else "Compilers","C    /    C++"),
            ("构建工具" if z else "Build tools","CMake    /    Perl"),
            ("x86    /    x86-64","NASM")],ticks=(.103,.329,.792) if z else (.105,.39,.799))
    elif part=="version":
        # Only the on-screen example contains the demonstration number.
        # Mark the leading tag letter, then carry the remainder across.
        label(c,"复制发布版本号" if z else "Copy the release version",100,240,70,719,INK)
        panel(c,s,(91.,302.,1736.,560.),49.)
        mono(c,RELEASES,161.,412.,42,1577,BLUE)
        left=266.
        h=88.
        cell=terminal_font(h).measureText("M")
        label(c,"示例标签" if z else "Example tag",left,562,42,620,DIM)
        label(c,"输入的版本号" if z else "Version to enter",1089,562,42,620,DIM)
        mono(c,"v"+SAMPLE_VERSION,left,700,h)
        at=.319 if z else .378
        guide(c,"ring",(left-12.,611.,cell+18.,114.),t,at*d,.64,1,size=5.2,lift=.09)
        k=step(d*(at+.056),d*(at+.145),t)
        label(c,"→",913,696,85,625,BLUE,k,align=.5)
        w=mono(c,SAMPLE_VERSION,1089,700,h,rgb=BLUE,fraction=step((at+.112)*d,(at+.245)*d,t))
        guide(c,"line",(1089.,734.,w,6.),t,(at+.271)*d,.72,2,size=5.8)
    elif part=="platform":
        spread(c,s,"按系统选一组" if z else "Choose your system",[
            ("Windows x64","Visual Studio    /    MSVC"),
            ("macOS 14+","Xcode Command Line Tools"),
            ("Linux x86-64 GNU","libstdc++.a")],columns=640,choices=(.094,.291,.489))
    elif part in CARGO_SETUP:
        # In each block the version prompt is deliberately the last line.
        # The terminal stays open for the common command that follows.
        title={"win":"Windows x64    /    PowerShell","mac":"macOS 14+    /    Terminal",
               "linux":"Linux x86-64 GNU    /    Terminal"}[part]
        focus={"win":(0,"+crt-static"),"mac":(0,"14.0"),"linux":(0,"''")}[part]
        at={"win":.606 if z else .548,"mac":.548,"linux":.591 if z else .493}[part]
        command(c,s,title,[(v,"") for v in CARGO_SETUP[part]],
                "出现提示后，粘贴去掉 v 的版本号，按回车" if z else
                "At the prompt, paste the version without the v and press Enter.",emphasis=focus,mark_at=at)
    elif part=="build":
        command(c,s,"编译并安装" if z else "Build and install",[(CARGO_INSTALL,"")],
                "在刚才的终端继续" if z else "Use the same terminal.",
                emphasis=(0,'"$cyberhandVersion"'))
    elif part=="aliases":
        command(c,s,"创建短命令" if z else "Create both short commands",[(CARGO_ALIASES,"")],
                "cyberhand    →    ch                   cyberhand-harness    →    chh",
                emphasis=(0,"install-aliases"))
    else:
        raise KeyError(part)


def draw(c,s,op):
    z,t,d=s.zh,s.sec,s.duration
    intro=s.row["shot"].startswith("open:")
    if intro:
        if op=="agent":
            folio(c,s,"","",("读取网页","运行本地命令","安装 CyberHand") if z else
                  ("Read web pages","Run local commands","Install CyberHand"),
                  "让助手代装" if z else "Use your agent")
        elif op in ("copy","paste"):
            page(c,s,op=="paste")
        elif op=="verify":
            results(c,s,"verify")
        elif op in ("tutor","skill"):
            teach(c,s,op=="tutor")
        elif op=="learn":
            editor_insert(c,s,"learn","让 CyberHand 教你" if z else "Ask CyberHand to teach you")
        elif op=="lesson":
            spread(c,s,"从哪一步开始" if z else "Choose where to start",[
                ("第一次安装" if z else "New here","npm    /    官方脚本    /    Cargo" if z else "npm    /    Official scripts    /    Cargo"),
                ("已经装好" if z else "Already installed","接入模型" if z else "Connect a model"),
                ("已经配置好" if z else "Model ready","发送第一条消息" if z else "Send your first message"),
            ],1)
        else:
            raise KeyError(op)
        return
    if op.startswith("cargo-"):
        cargo(c,s,op.removeprefix("cargo-"))
    elif op in ("parts","result"):
        parts(c,s,op=="result")
    elif op=="terminal":
        spread(c,s,"打开终端" if z else "Open a terminal",[
            ("Windows","开始菜单    /    搜索「终端」" if z else "Start menu    /    Search for Terminal"),
            ("macOS","聚焦搜索    /    终端" if z else "Spotlight    /    Terminal"),
            ("Linux","应用菜单    /    终端" if z else "Applications    /    Terminal")],
            choices=(.079,.568,.795) if z else (.095,.56,.783))
    elif op in ("versions","verify","success"):
        results(c,s,op)
    elif op=="node":
        folio(c,s,"Node.js","nodejs.org",("下载长期支持版（LTS）","按系统提示安装","重开终端，再查版本") if z else
              ("Download the LTS build","Install it","Reopen your terminal"),
              "安装 npm" if z else "Get npm")
    elif op=="choice":
        spread(c,s,"选一种方法" if z else "Choose one method",[
            ("npm","继续看这一节" if z else "Continue with this chapter"),
            ("官方脚本" if z else "Official script","一键安装    /    先检查再运行" if z else "Run immediately or review it first"),
            ("Cargo","从源码编译安装" if z else "Build from source")],
            choices=(.224,.521,.817) if z else (.186,.439,.773))
    elif op in ("install","policy"):
        policy=op=="policy"
        title=("PowerShell 禁止运行脚本" if z else "PowerShell blocks the script") if policy else (
            "用 npm 安装" if z else "Install with npm")
        command(c,s,title,[(FALLBACK if policy else NPM,"")],
                emphasis=(0,"npm.cmd" if policy else "--allow-scripts=cyberhand"),
                mark_at=(.544 if z else .476) if policy else 0.)
    elif op in ("auto-win","auto-unix"):
        automatic(c,s,op=="auto-win")
    elif op in ("skip","next-path"):
        # Jump past methods that would reinstall the same components.
        text=(("跳到「设置路径」" if z else "Jump to Set up your path") if op=="next-path" else
              ("跳到「检查安装与启动」" if z else "Skip to the installation check"))
        tw=label(c,text,960,541,82,712,INK,align=.5,cap=1620)
        guide(c,"line",(960-tw*.5,579,tw,8),t,d*.24,.94,2,size=6.4)
    elif op=="systems":
        spread(c,s,"选择官方安装脚本" if z else "Choose a release script",[
            ("Windows   ·   x64","install.ps1"),
            ("macOS 14+   ·   Apple Silicon / Intel","install.sh"),
            ("Linux   ·   x64  glibc","install.sh")],columns=940,terminal=True,
            choices=(.416,.639,.799) if z else (.435,.648,.81))
    elif op=="release":
        spread(c,s,"下载并检查脚本" if z else "Download and check the script",[
            ("GitHub",RELEASES),
            ("Windows","install.ps1"),
            ("macOS  /  Linux","install.sh")],focus=0,columns=487,terminal=True)
    elif op=="folder":
        spread(c,s,"在脚本所在文件夹打开终端" if z else "Open a terminal in the script folder",[
            ("Windows","PowerShell    /    Get-Item .\\install.ps1"),
            ("macOS  /  Linux","Terminal    /    ls ./install.sh")],terminal=True,choices=(.159,.52))
    elif op=="win":
        command(c,s,"在 PowerShell 里安装" if z else "Install in PowerShell",[(WIN,"")],
                "安装位置    "+WIN_PATH if z else "Install folder    "+WIN_PATH,
                emphasis=(0,r'$HOME\.local\bin'),mark_at=.627 if z else .516)
    elif op=="unix":
        command(c,s,"在 macOS 或 Linux 上安装" if z else "Install on macOS or Linux",[(UNIX,"")],
                "安装位置    "+UNIX_PATH if z else "Install folder    "+UNIX_PATH,
                emphasis=(0,"both"))
    elif op=="path":
        spread(c,s,"把安装目录加入 PATH" if z else "Add the folder to PATH",[
            ("Windows",WIN_PATH),("macOS  /  Linux",UNIX_PATH)],terminal=True,choices=(.131,.481))
    elif op=="winpath":
        spread(c,s,"Windows 用户变量" if z else "Windows user variables",[
            ("开始菜单" if z else "Start","编辑账户的环境变量" if z else "Edit environment variables for your account"),
            ("用户变量" if z else "User variables","Path    /    新建" if z else "Path    /    New"),
            ("安装目录" if z else "Install folder",WIN_PATH)],2)
    elif op=="unixpath":
        command(c,s,"macOS 和 Linux 的 PATH" if z else "Set PATH on macOS or Linux",[(EXPORT,"")],
                ("长期生效，把这一行写进启动文件，例如 ~/.zshrc 或 ~/.bashrc" if z else
                 "For future sessions, add this line to your shell profile, e.g. ~/.zshrc or ~/.bashrc"),
                emphasis=(0,UNIX_PATH))
    elif op=="fix":
        spread(c,s,"找不到命令" if z else "Command not found",[
            ("先试这一步" if z else "Start here","重开终端" if z else "Reopen the terminal"),
            ("PowerShell","Get-Command ch, chh"),
            ("macOS  /  Linux","command -v ch chh")],0)
    elif op=="start":
        launch(c,s)
    elif op=="mac":
        spread(c,s,"macOS 隐私与安全性" if z else "Privacy and Security on macOS",[
            ("屏幕录制" if z else "Screen Recording","让应用看屏幕" if z else "See the screen"),
            ("辅助功能" if z else "Accessibility","让应用操作电脑" if z else "Control the computer")],
            columns=750.)
    elif op=="linux":
        spread(c,s,"Linux 屏幕共享" if z else "Screen sharing on Linux",[
            ("需要看屏幕" if z else "Screen tasks","按提示选择要共享的屏幕" if z else "Choose a screen when prompted"),
            ("文字对话" if z else "Text chat","可以先跳过" if z else "Skip sharing for now")],
            1)
    elif op=="keys":
        keyboard(c,s)
    elif op=="tray":
        launch(c,s,tray=True)
    else:
        raise KeyError(op)
