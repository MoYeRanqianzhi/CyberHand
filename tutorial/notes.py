"""One set of copyable values for the static handout and offline player.

All fields are public names, routes or sample instructions. Do not add a key
input, external analytics, account state or authorization link to this material.
"""
import json
from course import CATALOG, LESSONS, ROUTES, STUDIO
from examples import DEMO, FOLDER, CONFIG_DOC, VARIABLE, WIN_FOLDER, code, files, inputs, models
from guidebook import (AUTO_UNIX, AUTO_WIN, BEIJING, CARGO_ALIASES, CARGO_INSTALL, CARGO_SETUP,
                       CARGO_TOOLS, CHECK, CHINA_CODING, CLOUD_ID, EXPORT, FALLBACK,
                       GET_UNIX, GET_WIN, GO_KEY, LOCAL, LOCAL_ID, NPM, PATHS, PICK, PROJECT, PULL,
                       RELEASES, REQUEST, SAMPLE_VERSION, SIGN_IN, SINGAPORE, SKILL, STEPS,
                       TEACH, UNIX, WIN, WIN_PATH)

CLOUD_KEY = "https://ollama.com/settings/keys"
AUTH_LINKS = {
    "openai":"https://platform.openai.com/api-keys",
    "claude":"https://platform.claude.com/settings/keys",
    "relay":"https://openrouter.ai/settings/keys",
    "deepseek":"https://platform.deepseek.com/api_keys",
    "bailian":"https://bailian.console.aliyun.com/model/settings/api-key",
    "qwen":"https://platform.qianwenai.com/home/api-keys",
    "qwencloud":"https://home.qwencloud.com/api-keys",
    "minimax":"https://platform.minimax.cn/console/home",
    "kimi":"https://platform.kimi.com/console/api-keys",
    "mimo":"https://mimo.mi.com/platform/console/api-keys",
    "go":"https://opencode.ai/console",
    "cloud":CLOUD_KEY,
}
PROMPTS = json.loads((LESSONS / "prompts.json").read_text(encoding="utf-8"))


def agent_call():
    # Directly ask for the terminal handoff. With just “Reply with OK”
    # the compact local model may append its own greeting after OK.
    return 'ch agent --model studio/'+LOCAL_ID+' "Call handoff with text OK"'


def docs(ch,lang,*,profile=DEMO):
    z=lang=="zh"
    content={"intro":"","fields":[],"tips":[],"links":[]}
    def L(a,b):
        return a if z else b

    def field(a,b,value):
        if not value:
            raise ValueError(f"Empty field in {ch}")
        content["fields"].append([L(a,b),value])

    def text(a,b):
        content["tips"].append(L(a,b))

    def link(a,b,path):
        content["links"].append([L(a,b),path])

    def intro(a,b):
        content["intro"]=L(a,b)

    def configuration(route):
        # The same printable profile, input list and form are built from
        # one route. Model ID and provider name can both contain dashes.
        name=route["id"]
        text(f"输入勾选{inputs(route,True)}。输出选文本，打开工具调用。保存后点「设为主模型」。",
             f"Under Input, select {inputs(route,False)}. Select Text under Output and enable tool calling. Save, then select Use model.")
        field("直接编辑 · models.json 示例","Edit directly · models.json example",code(models(name)))
        text("手写配置时，把这个渠道合并到已有的 providers 对象里。密钥和默认模型的写法见「直接编辑配置文件」。",
             "When editing files, merge this provider into your existing providers object. See Edit the configuration files for keys and defaults.")

    if ch=="skill":
        intro("把第一句话连同链接发给能读网页、能执行本地命令的助手。",
              "Send the first line, including its link, to an agent that can read websites and run local commands.")
        field("发给已有的 Agent","Ask your agent",REQUEST)
        field("让它检查结果","Ask for the result",CHECK[lang])
        field("让它带着你做","Learn step by step",TEACH[lang])
        text("Skill 就是最好的教程。助手能照着它教你。配好模型以后，也可以直接问 CyberHand。",
             "The skill itself is the best tutorial. Learn with your existing agent, or ask CyberHand after setup.")
        text("自己动手就接着看下一章。已经安装好，跳到「接入模型」。",
             "To install it yourself, continue to the next chapter. Already installed? Jump to Connect a model.")
        link("项目首页","Project page","https://"+PROJECT+("" if z else "/blob/main/README.en.md"))
        link("安装 Skill","Installation skill",SKILL)
    elif ch=="auto":
        intro("只复制对应系统的那一条。命令会立即运行项目发布页的脚本，同时安装 ch 和 chh。执行前先核对仓库和脚本来源。",
              "Copy just the command for your OS. It runs the release script immediately and installs both ch and chh. Check the project and script source first.")
        field("Windows x64 · PowerShell","Windows x64 · PowerShell",AUTO_WIN)
        field("macOS 14+ 或 Linux x64 glibc","macOS 14+ or Linux x64 glibc",AUTO_UNIX)
        text("安装后跳到「设置路径」。如果想先检查文件，直接看「先检查脚本再安装」。",
             "After installing, jump to Set up your path. To read the script first, choose Review the script before installing.")
        for filename in ("install.ps1","install.sh"):
            link("查看 "+filename,"Read "+filename,"https://"+PROJECT+"/blob/main/"+filename)
        link("官方发布页","Official release",RELEASES)
    elif ch=="npm":
        intro("npm、官方脚本、Cargo 选一种就好。ch 是命令行工具。多加一个 h，运行 chh 就能打开桌面浮窗。",
              "Choose one method. Use npm, run an official script or build with Cargo. Run ch in the terminal. Add one more h to open the floating window with chh.")
        for name in ("node","npm"):
            field("检查 "+name+" 版本","Check "+name+" version",name+" --version")
        field("安装两个程序","Install both",NPM)
        field("PowerShell 禁止运行 npm.ps1 时使用","If PowerShell blocks npm.ps1",FALLBACK)
        text("找不到 npm 时，先从 Node.js 官网安装 LTS 版，重开终端。安装完成后跳到检查安装。",
             "If npm is missing, install the LTS version of Node.js and reopen your terminal. Then skip to the installation check.")
        link("下载 Node.js","Download Node.js","https://nodejs.org/en/download")
    elif ch=="scripts":
        intro("先选自己的系统。可以在发布页下载脚本，或在空文件夹打开终端，用第一条命令下载。打开文件检查后，再运行同一系统的第二条命令。",
              "Choose your OS. Download the script from the release page or use the first command for your OS in an empty folder. Read it, then run the second command for that OS in the same folder.")
        field("Windows · 下载到当前目录","Windows · Download into this folder",GET_WIN)
        field("Windows · 检查后用 PowerShell 运行","Windows · Review, then run in PowerShell",WIN)
        field("macOS / Linux · 下载到当前目录","macOS / Linux · Download into this folder",GET_UNIX)
        field("macOS / Linux · 检查后运行","macOS / Linux · Review, then run",UNIX)
        text("运行完接着设置路径。","Next, set up your path.")
        link("官方发布页","Release assets",RELEASES)
        for src in ("install.ps1","install.sh"):
            link(src,src,RELEASES+"/download/"+src)
    elif ch=="path":
        intro("两种脚本默认安装到用户目录下的 .local/bin。安装后重开终端，能运行两个短命令就可以跳过这一步。",
              "Both scripts install under .local/bin in your home folder by default. If both short commands work in a new terminal, skip this step.")
        field("Windows · 添加到用户变量 Path","Windows · Add to your user Path",WIN_PATH)
        field("macOS / Linux · 更新当前 shell 的 PATH","macOS / Linux · Update your shell path",EXPORT)
        text("Windows 搜索“编辑账户的环境变量”，打开用户变量 Path，新建一行，填入安装目录，确认后重开终端。若脚本被管理策略禁用，请用 npm 路线。",
             "On Windows, edit the environment variables for your account. Add the folder as a new Path entry. Confirm and reopen your terminal. Use npm if your policy blocks the script.")
        text("macOS 或 Linux 想让设置一直生效，把 export 这一行加入当前 shell 对应的启动文件，例如 ~/.zshrc 或 ~/.bashrc。",
             "On macOS or Linux, add the export line to your shell profile, such as ~/.zshrc or ~/.bashrc, to keep it for future sessions.")
        text("重开终端后直接跳到「检查安装与启动」。","Open a new terminal and jump to Check the install and launch.")
        link("安装文档","Installation guide","https://"+PROJECT+"/blob/main/docs/install.md")
    elif ch=="cargo":
        intro("自己编译才需要这一节。先准备 Rust、C 和 C++ 编译工具、CMake、Perl。x86 和 x86-64 还需要 NASM。只用对应系统的设置。在同一个新终端里操作，提示输入版本时，粘贴去掉开头 v 的发布版本号。",
              "Use this chapter to build from source. Install Rust, C and C++ build tools, CMake and Perl. Add NASM on x86 and x86-64. In one fresh terminal, run only the setup block for your OS. At the prompt, paste the release version without the initial v.")
        field("检查两个工具的版本","Check both tool versions","\n".join(CARGO_TOOLS))
        # The version is user input, not a copied placeholder. In both
        # shells finish reading it before pasting the install command.
        field("Windows x64 · PowerShell · 先安装 Visual Studio 的 C++ 桌面开发工具",
              "Windows x64 · PowerShell · Install Visual Studio Desktop development with C++ first",
              "\n".join(CARGO_SETUP["win"]))
        field("macOS 14+ · 先安装 Xcode 命令行工具",
              "macOS 14+ · Install the Xcode Command Line Tools first","\n".join(CARGO_SETUP["mac"]))
        field("Linux x86-64 GNU · 编译工具需提供 libstdc++.a",
              "Linux x86-64 GNU · Your C++ toolchain must supply libstdc++.a","\n".join(CARGO_SETUP["linux"]))
        field("输入版本号后，在原终端编译安装","After entering the version, build in the same terminal",CARGO_INSTALL)
        field("编译成功后创建 ch 和 chh","After a successful build, create ch and chh",CARGO_ALIASES)
        text("Cargo 默认不选择预发布版。复制版本号时保留完整的预发布后缀，输入后按回车，再复制编译安装命令。",
             "Cargo skips prereleases by default. Keep the entire prerelease suffix. Enter the version and press Enter before copying the build command.")
        text("两个程序默认安装在用户目录的 .cargo/bin。找不到命令就把这个目录加入 PATH，再打开新终端。只装一个组件时，把末尾的 cyberhand 改为 cyberhand-cli 或 cyberhand-harness。只装浮窗时用 cyberhand-harness install-aliases。",
             "The default install directory is .cargo/bin in your home folder. If needed, add it to PATH and reopen your terminal. To install one component, replace the final cyberhand with cyberhand-cli or cyberhand-harness. For the window alone, use cyberhand-harness install-aliases.")
        link("安装 Rust 和 Cargo","Install Rust and Cargo","https://rustup.rs")
        link("复制发布版本号","Copy the release version",RELEASES)
        link("查看 Cargo 可用的版本","Versions available on crates.io","https://crates.io/crates/cyberhand/versions")
        link("编译环境","Build prerequisites","https://"+PROJECT+"/blob/main/docs/install.md")
    elif ch=="check":
        intro("检查两个名称和版本，再运行 chh。运行完脚本后找不到命令，先重开终端。",
              "Check both names and versions, then run chh. Reopen the terminal if the commands are missing.")
        field("命令行","Command line","ch --version")
        field("桌面浮窗","Floating window","chh --version")
        field("启动浮窗（一个 c，两个 h）","Open the floating window (one c, two h’s)","chh")
        field("Windows 查找程序","Locate the programs in PowerShell","Get-Command ch, chh")
        field("macOS 或 Linux 查找程序","Locate the programs in your shell","command -v ch chh")
        field("npm 全局目录","Find the global npm prefix","npm prefix -g")
        text("脚本安装参照「设置路径」。用 npm 时，Windows 查全局目录，macOS 和 Linux 查该目录里的 bin。Cargo 默认装在用户目录的 .cargo/bin。把对应路径加入 PATH。",
             "For scripts, see Set up your path. For npm, use the global prefix on Windows and its bin subfolder on macOS or Linux. For Cargo, look in .cargo/bin under your home folder by default. Add the correct folder to PATH.")
        text(f"画面中的 {SAMPLE_VERSION} 是示例。两个程序显示同一版本即可。Windows 和 Linux 按 Alt + X，Mac 按 Option + X。也可以点托盘图标，或重新运行 chh。",
             f"The version {SAMPLE_VERSION} is an example. Check that both programs show the same version. Press Alt + X on Windows and Linux, or Option + X on Mac. You can also click the tray icon or run chh again.")
        text("Mac 按需授予录屏和辅助功能权限。Linux 如果提示共享屏幕，选择要操作的屏幕。",
             "Grant screen recording and accessibility on macOS as needed. On Linux, choose a screen if prompted.")
        link("安装文档","Installation guide","https://"+PROJECT+"/blob/main/docs/install.md")
    elif ch=="tray":
        intro("浮窗启动后，单击图标即可再次打开输入框。Windows 看任务栏时钟旁或折叠区，Mac 看菜单栏，Linux 看桌面面板。",
              "Once the app is running, click its icon to bring back the input box. Check the clock area or hidden icons on Windows, the Mac menu bar or the Linux desktop panel.")
        text("Windows 右键点击图标，选择「主模型」→「配置渠道与模型」。添加模型后，也能从「主模型」直接切换。",
             "On Windows, right-click the icon. Choose Model → Manage providers and models. Return to Model to switch between saved models.")
        text("选「设置」可以改快捷键和麦克风。选「会话」可查看历史展示和消息时间线。",
             "Open Settings for keyboard shortcuts and microphone choices. Use Conversations for past cards or the message timeline.")
        link("浮窗与托盘","Floating window and tray","https://"+PROJECT+"/blob/main/docs/harness.md")
    elif ch=="connect":
        intro("添加渠道并保存，添加模型并保存，再设为主模型。一个渠道可以有多个模型。",
              "Add and save a provider. Add and save a model. Then select Use model. A provider can have several models.")
        field("浮窗内输入","In the floating window","/providers")
        field("终端内输入","In a terminal","chh providers")
        text("使用 chh providers 单独打开设置后，回到终端运行 chh 唤出浮窗。",
             "If you opened settings separately, use chh to bring up the floating window.")
        text("密钥只进密钥栏，保存在 auth.json。不要把密钥贴进聊天、截图、视频或仓库。环境变量栏只写变量名，已设置的变量优先。",
             "A key entered in the key field is stored in auth.json. Never share it in chat, screenshots, video or Git. In the variable field enter only its name. A defined variable takes priority.")
        text("主模型需要文本输入、文本输出和工具调用。截图用图片输入，录音用音频输入，视频文件用视频输入。实时通话另行设置。",
             "A main model needs text input, text output and tools. Select Image for screenshots, Audio for recordings and Video for clips. Live calls have separate settings.")
        text("换模型前查看当前平台、区域和套餐的模型列表，按接口能接收的输入类型勾选。勾选只声明能力。实际发送还取决于客户端协议和文件格式。",
             "Check the catalog for your provider, region and plan. Match the inputs to your endpoint. Checkboxes declare capabilities. Sending files also depends on the client protocol and file type.")
        link("模型配置文档","Model configuration","https://"+PROJECT+"/blob/main/docs/configuration.md")
    elif ch in ROUTES:
        route=ROUTES[ch]
        site,zh,en=STEPS[ch]
        content["intro"]="   →   ".join(zh if z else en)
        if ch=="relay":
            intro("示例用 OpenRouter。其他中转站按它提供的接口、密钥和模型名填写。",
                  "This example uses OpenRouter. For another gateway, use its own URL, key and model name.")
        if ch=="go":
            intro("选择已订阅 Go 的工作区，点头像，进入 API Keys，创建并复制密钥。",
                  "Select the workspace with Go. Open the account menu, choose API keys, then create and copy a key.")
        if ch=="cloud":
            intro("直连云端使用订阅账号的 API 密钥。用本机转发则先登录。选一组配置即可。",
                  "Connect directly with an API key from the subscribed account, or sign in on your local server. Choose one setup.")
        field("渠道 ID 示例","Example provider ID",ch)
        field("默认协议","Default protocol",route["api"])
        title=("国内站服务地址","China base URL") if route.get("other") else ("服务地址","Base URL")
        if ch=="cloud":title=("直连云端 · 服务地址","Direct cloud · Base URL")
        field(*title,route["base"])
        if route.get("other"):
            field("国际站服务地址","International base URL",route["other"])
        if ch=="go":
            field("会话请求头 · Go 必填","Session header · Required for Go",GO_KEY)
            text("这里虽然写着可选，但用 Go 必须填。只填名称，无需冒号或请求头的值。CyberHand 自动为同一任务带上稳定标识。",
                 "Go requires this field even though it says optional. Paste the name only, without a colon or a value. CyberHand sends a stable ID for the task.")
        field("直连云端 · 模型 ID" if ch=="cloud" else "模型 ID 示例",
              "Direct cloud · Model ID" if ch=="cloud" else "Example model ID",route["model"])
        if ch=="openai":
            field("使用已设置的环境变量时填名称","Optional variable name", "OPENAI_API_KEY")
            text("ChatGPT 会员和 API 分开计费。先选项目、查看 API 额度。服务地址写到 /v1。视频文件还需客户端的 Responses 协议支持发送视频。",
                 "ChatGPT and API usage have separate billing. Choose your project and check API credit. Stop the URL at /v1. Video uploads require a client that can send video through Responses.")
            link("开发者平台账单","API billing","https://platform.openai.com/settings/organization/billing/overview")
        elif ch=="claude":
            text("使用 Anthropic 开发者控制台的 API 密钥。只填根域名，CyberHand 自动补上 /v1/messages。",
                 "Use a key from the Anthropic developer console. Enter just the host. CyberHand adds /v1/messages.")
        elif ch=="relay":
            text("这个中转入口给 Astra 列出的输入包含图片和音频。即使模型同名，也要按中转站提供的输入列表配置。",
                 "This gateway lists images and audio for Astra. Check the gateway’s own list even when the model name matches.")
            for suffix,proto in PATHS:
                field("请求路径以 "+suffix+" 结尾","Request path ends in "+suffix,proto)
            text("保留网关路径前缀和模型名里的斜杠。模型需要支持工具调用。请求和附件会通过中转站，请选用你信任的服务。",
                 "Keep the gateway prefix and the slash in the model ID. Select a model with tools. Your requests and attachments go through the gateway, so use one you trust.")
        elif ch=="deepseek":
            text("官方端点使用 deepseek-flash。只做文字任务时图片可不选，处理屏幕截图时勾选图片。",
                 "Use deepseek-flash on the official endpoint. Image is optional for text tasks. Select it for screenshots.")
        elif ch=="bailian":
            field("北京 · 业务空间模板","Beijing workspace template",BEIJING)
            field("新加坡 · 业务空间模板","Singapore workspace template",SINGAPORE)
            text("第一条地址用于北京按量计费。使用业务空间地址时，直接复制控制台中的完整地址，替换含花括号的占位符。地域、空间、密钥和模型保持一致。",
                 "The first URL is for Beijing pay as you go. For a workspace URL, copy the whole address from your console. Replace the placeholder including braces. Match region, workspace, key and model.")
        elif ch=="qwen":
            text("千问网页 Plus、Pro 用于支持千问账号登录的官方工具。接入 CyberHand 用千问 AI 平台的北京 Token Plan 专属密钥。QwenCloud 和百炼分别看下一章。",
                 "Chat Plus and Pro sign in to supported Qwen tools. For CyberHand, use a Beijing Token Plan key from the Qianwen platform. See the following chapters for QwenCloud and Model Studio.")
        elif ch=="qwencloud":
            text("域名中有 qwencloudapi。请使用 QwenCloud 的套餐密钥。",
                 "The domain contains qwencloudapi. Pair it with the key issued for your QwenCloud plan.")
        elif ch=="coding":
            text("仅选择订单上的 Coding Plan。订阅 Token Plan 时使用前一章的地址和密钥。",
                 "Choose this for an existing Coding Plan order. Use the previous chapter for a Token Plan.")
        elif ch=="token":
            text("个人版用套餐专属密钥。团队版先由管理员分配席位。地址与按量计费不同。",
                 "Use a personal plan key or a team seat assigned by your administrator. This endpoint is separate from pay as you go.")
        elif ch=="glm":
            field("智谱国内编程套餐","Zhipu China Coding Plan",CHINA_CODING)
        elif ch=="kimi":
            text("这里使用开发者平台的 API 额度。网页会员单独计算。",
                 "This uses your developer account balance. Chat subscriptions are billed separately.")
        elif ch=="cloud":
            field("通过本机 · 登录","Local server · Sign in",SIGN_IN)
            field("通过本机 · 服务地址","Local server · Base URL",LOCAL)
            field("通过本机 · 模型 ID","Local server · Model ID",CLOUD_ID)
            text("本机转发密钥栏留空，保持 Ollama 运行。带 :cloud 的模型仍在云端推理。纯本地模型看下一章。",
                 "With the local server leave the key blank and keep Ollama running. The :cloud model runs remotely. The next chapter covers local inference.")
        elif ch=="mimo":
            text("这里使用小米 MiMo 开放平台按量计费的 API 密钥。按平台列表保留模型名的小写形式。",
                 "Use a standard API key from Xiaomi MiMo. Keep the lowercase model ID from the catalog.")
        if ch in ("qwen","qwencloud","token","coding"):
            text("按套餐的模型列表选择工具和输入能力。用订阅进行交互式工作，脚本和后台服务走按量计费。",
                 "Match the tool and input options on your plan. Use subscriptions interactively. For scripts and background services, use pay as you go.")
        if route.get("other"):
            text("地址和密钥由同一平台提供。按所在平台当前的模型列表填写模型 ID。",
                 "Use an address and key from the same platform. Choose the model ID from its current catalog.")
        configuration(route)
        url=AUTH_LINKS.get(ch,"https://"+site)
        if ch in ("kimi","minimax","glm"):
            link("国内站控制台","China console",url)
            intl={"kimi":"https://platform.kimi.ai/console/api-keys",
                  "minimax":"https://platform.minimax.io/console/home","glm":"https://z.ai/"}
            link("国际站","International platform",intl[ch])
        else:
            link("打开平台","Open platform",url)
        for i,v in enumerate(route["docs"]):
            if z and ch=="mimo":
                v=v.replace("/en-US/","/zh-CN/")
            if "raw.githubusercontent.com/" not in v and "github.com/" not in v:
                link(f"官方参考 {i+1}",f"Reference {i+1}",v)
    elif ch=="local":
        intro("下载并启动 Ollama。下面用支持图片输入和工具调用的千问 3.5 4B 演示。", "Install and launch Ollama. This example uses Qwen 3.5 4B with vision and tools.")
        field("下载模型","Download the model",PULL)
        field("查 NAME 列","Read the NAME column",PICK)
        field("渠道 ID","Provider ID","studio")
        field("协议","Protocol",STUDIO["api"])
        field("服务地址","Base URL",LOCAL)
        field("模型 ID","Model ID",LOCAL_ID)
        text("默认本机服务的密钥、环境变量和会话请求头都留空。",
             "Leave the key, variable and session header empty for the default local service.")
        configuration(STUDIO)
        text("保持 Ollama 运行。首次加载模型需要一点时间。换模型请按 ollama list 的 NAME 列输入完整名称。",
             "Keep Ollama running. The first load takes a moment. If you change models, copy the complete NAME from ollama list.")
        text("工具说明和对话都占上下文。碰到上下文不足或反复重试，在 Ollama 设置里把 Context length 调到 16K，内存充足可用 32K。",
             "Tool instructions and chat both take space. If the context fills or the model keeps retrying, set Context length in Ollama to 16K, or 32K if memory permits.")
        link("下载 Ollama","Download Ollama","https://ollama.com/download")
        link("调整上下文长度","Adjust context length","https://docs.ollama.com/context-length")
        link("模型说明","Model card","https://ollama.com/library/"+LOCAL_ID)
        link("连接说明","Connection guide","https://docs.ollama.com/openai")
    elif ch=="files":
        # In the film and the printed handout we walk through DeepSeek.
        # The offline player can substitute a different, CLI-checked set of
        # files. Only public sample values are embedded, never a key input.
        route=CATALOG[profile]
        intro("视频用 DeepSeek 示范。已有文件先备份，再合并需要的字段。用界面配好的可直接跳到下一章。",
              "The film uses DeepSeek. Back up existing files and merge only the fields you need. Skip ahead if you used the setup window.")
        field("Windows · 资源管理器地址栏","Windows · File Explorer address bar",WIN_FOLDER)
        field("macOS / Linux · 用户目录下","macOS / Linux · Inside your home directory",FOLDER)
        for name,data in files(profile).items():
            field(name,name,code(data))
        if profile==DEMO:
            field("改用环境变量 · models.json 完整替代方案","Environment variable · alternative models.json",code(models(DEMO,VARIABLE)))
        field("检查配置 · 终端","Check your profiles in a terminal","ch models")
        field("运行中的浮窗 · 空闲时重新加载","Reload in the floating window while idle",PROMPTS[lang+"/reload"])
        field("也可从终端重新加载","Or reload from your terminal","chh reload")
        text("设置过 CYBERHAND_HOME 就用它指定的绝对路径。没有目录就创建。已有 .jsonc 时编辑原文件，同名的 .json 和 .jsonc 只保留一份。",
             "Use the absolute directory in CYBERHAND_HOME if set. Create it if needed. Edit existing .jsonc files in place. Use just one extension per name.")
        text("切换渠道后，核对服务地址、模型 ID 和输入类型。凭据里的渠道名和默认模型斜杠前的名称必须相同。",
             "Check the base URL, model ID and inputs for your provider. The provider name in your credentials must match the name before the first slash in each default.")
        if route.get("other"):
            text("示例使用国内站。国际站请把 base_url 换成 "+route["other"]+"，并使用对应平台的密钥。",
                 "The sample uses the China endpoint. For the international platform, change base_url to "+route["other"]+" and use its key.")
        if profile=="cloud":
            text("这里演示直连 Ollama Cloud，使用订阅账户的密钥。通过本地服务转发的写法见云端模型一章。",
                 "These files connect directly to Ollama Cloud with your subscription key. See the cloud chapter for the local server option.")
        if profile=="go":
            text("Go 的 session_header 保留 "+GO_KEY+"。CyberHand 会自动生成每个任务的值。",
                 "Keep "+GO_KEY+" in session_header for Go. CyberHand supplies the value for each task.")
        if route["auth"]=="key":
            text("在自己电脑上替换 auth.json 中的 YOUR_API_KEY，只允许本人读取。不要上传密钥或分享配置目录。",
                 "Replace YOUR_API_KEY privately in auth.json. Restrict access to your account. Never publish the key or share the settings folder.")
        else:
            text("本地 Ollama 不需要 auth.json。请保持 Ollama 运行。", "Local Ollama needs no auth.json. Leave the app running.")
        if profile==DEMO:
            text("改用环境变量时，提前设置 DEEPSEEK_API_KEY。第二份 models.json 里的 api_key_env 只填变量名，此时可以省略这个渠道的 auth.json 条目。",
                 "To use the alternative models.json, set DEEPSEEK_API_KEY before launch. Enter just its name in api_key_env. You can then omit this provider from auth.json.")
        text("命令行用 config.json 的 agent.model。浮窗优先用 app.json 的 model，省略时沿用 agent.model。ch models 只检查本地配置，发一条消息才会请求服务商。",
             "The CLI uses agent.model in config.json. The desktop app checks model in app.json first, then agent.model. The models command reads local files. Send a message to test the actual connection.")
        link("完整配置参考","Configuration reference",CONFIG_DOC)
    elif ch=="first":
        intro("从浮窗发送消息，等它显示结果卡片。","Send a message in the floating window and wait for the result card.")
        field("切换已配置的主模型","Switch between configured models","/model")
        field("复制到浮窗并发送","Send from the floating window",PROMPTS[lang+"/hello"])
        text("按 Enter 或点箭头。浮窗收起后，等待「已连接」卡片。show 会展示结果。单独完成任务不会自动弹出正文。",
             "Press Enter or use the arrow. Wait for the Connected card. The show tool displays the result. Finishing the task alone does not pop up the response.")
        field("终端列出模型，查看 models 里的完整名称","Read the full name under models","ch models")
        field("命令行示例","Command-line example",agent_call())
        text("返回的 JSON 里，message 是回复正文。这里让模型用 handoff 结束任务，把 OK 写进回复。",
             "Read the message field in the JSON result. This command asks the model to finish with handoff and put OK in the reply.")
        text("用你自己的渠道 ID/模型 ID 替换 studio/"+LOCAL_ID+"。浮窗选择保存在 app.json。命令行使用 --model 或 config.json 的 agent.model。",
             "Replace studio/"+LOCAL_ID+" with your provider ID/model ID. The desktop selection is saved in app.json. For the CLI use --model or agent.model in config.json.")
        text("只向你信任的模型发送任务。默认代理可以读写文件并运行命令。想收紧权限，可在 config.json 把 agent.file_access 设为 workspace、agent.shell 设为 false。",
             "Use a model you trust. The agent can read and write files and run commands by default. For tighter access, set agent.file_access to workspace and agent.shell to false in config.json.")
        link("浮窗使用说明","Floating window guide","https://"+PROJECT+"/blob/main/docs/harness.md")
        text("浮窗收起后没看到卡片，先输入 /shows 恢复收起的结果。若没有结果，重发讲义里的完整提示词，让模型单独调用 show。",
             "If the card is hidden, type /shows to bring it back. If there is no result, resend the full prompt from this guide to ask for a standalone show call.")
    elif ch=="help":
        intro("先看错误码，再检查相应字段。","Use the error code to find the setting to check.")
        for a,b in [
            ("401　重新核对密钥和已设置的环境变量。","401    Check the API key and any defined key variable."),
            ("403　确认所属项目、模型权限和套餐范围。","403    Check the project, model permissions and plan."),
            ("404　核对协议、地址前缀和模型 ID，避免重复填写请求路径。","404    Check the protocol, address prefix and model ID. Avoid a duplicated request path."),
            ("429　检查额度和请求频率，按服务提示重试。","429    Check the balance and rate limits. Follow the retry instructions."),
            ("选不了主模型，核对文字输入、文字输出和工具调用。","If the model cannot be selected, check text input, text output and tools."),
            ("能聊天却发不了附件时，核对模型输入、所用接口和文件格式。","If chat works but an attachment fails, check the input types, endpoint and file format."),
            ("本机连接被拒绝时，打开 Ollama，检查端口和已下载模型。","If a local connection is refused, open Ollama and check the port and the installed models."),
            ("Go 缺少请求头，在渠道设置的会话请求头栏填 "+GO_KEY+"，保存后重试。",
             "For Go, enter "+GO_KEY+" in Session header, save the provider and try again.")]:
            text(a,b)
        field("Go 会话请求头","Go session header",GO_KEY)
        field("Ollama 模型列表","Ollama models",PICK)
        field("继续请 CyberHand 教你","Ask CyberHand to teach you",
              PROMPTS[lang+"/learn"])
    else:
        raise KeyError(ch)
    return content
