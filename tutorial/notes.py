"""One set of copyable values for the static handout and offline player.

All fields are public names, routes or sample instructions. Do not add a key
input, external analytics, account state or authorization link to this material.
"""
import json
from course import LESSONS, ROUTES
from guidebook import (BEIJING, CHECK, CHINA_CODING, CLOUD_ID, EXPORT, FALLBACK,
                       GO_KEY, LOCAL, LOCAL_ID, NPM, PATHS, PICK, PROJECT, PULL,
                       RELEASES, REQUEST, SIGN_IN, SINGAPORE, SKILL, STEPS,
                       TEACH, UNIX, UNIX_PATH, WIN, WIN_PATH)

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
    return 'ch agent --model studio/'+LOCAL_ID+' "Reply with OK."'


def docs(ch,lang):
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
    elif ch=="npm":
        intro("npm 和官方脚本选一种。ch 是命令行工具。多加一个 h，运行 chh 就能打开桌面浮窗。",
              "Choose npm or the release scripts. Use ch on the command line. Add one more h to open the floating window with chh.")
        for name in ("node","npm"):
            field("检查版本","Check the version",name+" --version")
        field("安装两个程序","Install both",NPM)
        field("PowerShell 禁止运行 npm.ps1 时使用","If PowerShell blocks npm.ps1",FALLBACK)
        text("找不到 npm 时，先从 Node.js 官网安装 LTS 版，重开终端。安装完成后跳到检查安装。",
             "If npm is missing, install the LTS version of Node.js and reopen your terminal. Then skip to the installation check.")
        link("下载 Node.js","Download Node.js","https://nodejs.org/en/download")
    elif ch=="scripts":
        intro("在发布页下载对应脚本，打开检查。到脚本所在目录打开终端。只执行与你系统对应的命令。",
              "Download and read the script for your OS. Open a terminal in its folder. Run only the line for your system.")
        field("Windows x64 · PowerShell","Windows x64 · PowerShell",WIN)
        field("添加到用户变量 Path","Add to your user Path",WIN_PATH)
        field("macOS 14+ 或 Linux x64 glibc","macOS 14+ or Linux x64 glibc",UNIX)
        field("更新当前 shell 的 PATH","Update PATH in this shell",EXPORT)
        text("Windows 搜索“编辑账户的环境变量”，打开用户变量 Path，新建一行，填入安装目录，确认后重开终端。若脚本被管理策略禁用，请用 npm 路线。",
             "On Windows, edit the environment variables for your account. Add the folder as a new Path entry. Confirm and reopen your terminal. Use npm if your policy blocks the script.")
        text("macOS 或 Linux 想让设置一直生效，把 export 这一行加入当前 shell 对应的启动文件，例如 ~/.zshrc 或 ~/.bashrc。",
             "On macOS or Linux, add the export line to your shell profile, such as ~/.zshrc or ~/.bashrc, to keep it for future sessions.")
        link("官方发布页","Release assets",RELEASES)
        for src in ["install.ps1","install.sh"]:
            link(src,src,RELEASES+"/download/"+src)
    elif ch=="check":
        intro("检查两个名称和版本，再运行 chh。运行完脚本后找不到命令，先重开终端。",
              "Check both names and versions, then run chh. Reopen the terminal if the commands are missing.")
        field("命令行","Command line","ch --version")
        field("桌面浮窗","Floating window","chh --version")
        field("启动浮窗（一个 c，两个 h）","Open the floating window (one c, two h’s)","chh")
        field("Windows 查找程序","Locate the programs in PowerShell","Get-Command ch, chh")
        field("macOS 或 Linux 查找程序","Locate the programs in your shell","command -v ch chh")
        field("npm 全局目录","Find the global npm prefix","npm prefix -g")
        text("脚本安装检查上章的目录。用 npm 时，Windows 查全局目录，macOS 和 Linux 查该目录里的 bin。把对应路径加入 PATH。",
             "For scripts, check the folder in the previous chapter. For npm, use the global prefix on Windows and its bin subfolder on macOS or Linux. Add that folder to PATH.")
        text("Windows、X11 用 Alt + X，Mac 用 Option + X。Wayland 点击托盘或重新运行 chh。",
             "Use Alt + X on Windows and X11, Option + X on macOS. On Wayland, use the tray or launch chh again.")
        text("在 Mac 上按需授予录屏和辅助功能权限。Wayland 按提示选择共享的屏幕。纯文字交流无需共享屏幕。",
             "Grant screen recording and accessibility on macOS when needed. On Wayland select a screen when asked. Text chat needs no screen sharing.")
        link("安装文档","Installation guide","https://"+PROJECT+"/blob/main/docs/install.md")
    elif ch=="connect":
        intro("添加渠道并保存，添加模型并保存，再设为主模型。一个渠道可以有多个模型。",
              "Add and save a provider. Add and save a model. Then select Use model. A provider can have several models.")
        field("浮窗内输入","In the floating window","/providers")
        field("终端内输入","In a terminal","chh providers")
        text("使用 chh providers 单独打开设置后，回到终端运行 chh 唤出浮窗。",
             "If you opened settings separately, use chh to bring up the floating window.")
        text("密钥只进密钥栏，保存在 auth.json。不要把密钥贴进聊天、截图、视频或仓库。环境变量栏只写变量名，已设置的变量优先。",
             "A key entered in the key field is stored in auth.json. Never share it in chat, screenshots, video or Git. In the variable field enter only its name. A defined variable takes priority.")
        text("主模型必须支持文字输入、文字输出和工具调用。按模型实际能力选择图片输入。保存后前往「发送第一条消息」。",
             "The main model must read and write text and support tools. Enable image input if the model supports it. Finish at Send your first message.")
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
            text("ChatGPT 会员和 API 分开计费。先选项目、查看 API 额度。服务地址写到 /v1。这个模型可开启图片输入。",
                 "ChatGPT and API usage have separate billing. Choose your project and check API credit. Stop the URL at /v1. This model accepts image input.")
            link("开发者平台账单","API billing","https://platform.openai.com/settings/organization/billing/overview")
        elif ch=="claude":
            text("使用 Anthropic 开发者控制台的 API 密钥。只填根域名，CyberHand 自动补上 /v1/messages。",
                 "Use a key from the Anthropic developer console. Enter just the host. CyberHand adds /v1/messages.")
        elif ch=="relay":
            for suffix,proto in PATHS:
                field("请求路径以 "+suffix+" 结尾","Request path ends in "+suffix,proto)
            text("保留网关路径前缀和模型名里的斜杠。模型需要支持工具调用。请求和附件会通过中转站，请选用你信任的服务。",
                 "Keep the gateway prefix and the slash in the model ID. Select a model with tools. Your requests and attachments go through the gateway, so use one you trust.")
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
            text("本机转发密钥栏留空，保持 Ollama 运行。带 -cloud 的模型仍在云端推理。纯本地模型看下一章。",
                 "With the local server leave the key blank and keep Ollama running. The -cloud model runs remotely. The next chapter covers local inference.")
        elif ch=="mimo":
            text("这里使用小米 MiMo 开放平台按量计费的 API 密钥。按平台列表保留模型名的小写形式。",
                 "Use a standard API key from Xiaomi MiMo. Keep the lowercase model ID from the catalog.")
        if ch in ("qwen","qwencloud","token","coding"):
            text("选套餐列表里支持工具调用的文本模型。用订阅进行交互式工作，脚本和后台服务走按量计费。",
                 "Use a text model on your plan with tool support. Use subscriptions interactively. For scripts and background services, use pay as you go.")
        if route.get("other"):
            text("地址和密钥由同一平台提供。按所在平台当前的模型列表填写模型 ID。",
                 "Use an address and key from the same platform. Choose the model ID from its current catalog.")
        text("填入密钥，保存渠道。添加模型，保留文字输入、文字输出和工具调用，保存后点「设为主模型」。" if ch!="cloud" else
             "保存渠道，添加模型并保存，点「设为主模型」。",
             "Enter the key and save the provider. Add the model with text input, output and tools enabled. Save it and select Use model." if ch!="cloud" else
             "Save the provider. Add and save the model, then select Use model.")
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
        intro("下载并启动 Ollama。下面用支持工具调用的千问 3 演示。", "Install and launch Ollama. This example uses a Qwen 3 model with tools.")
        field("下载模型","Download the model",PULL)
        field("查 NAME 列","Read the NAME column",PICK)
        field("渠道 ID","Provider ID","studio")
        field("协议","Protocol","openai-completions")
        field("服务地址","Base URL",LOCAL)
        field("模型 ID","Model ID",LOCAL_ID)
        text("默认本机服务的密钥、环境变量和会话请求头都留空。保留文字输入、文字输出和工具调用，保存并设为主模型。",
             "Leave the key, variable and session header empty for the default local service. Keep text in, text out and tools on. Save the model and select Use model.")
        text("保持 Ollama 运行。首次加载模型需要一点时间。换模型请按 ollama list 的 NAME 列输入完整名称。",
             "Keep Ollama running. The first load takes a moment. If you change models, copy the complete NAME from ollama list.")
        text("工具说明和对话都占上下文。碰到上下文不足或反复重试，在 Ollama 设置里把 Context length 调到 16K，内存充足可用 32K。",
             "Tool instructions and chat both take space. If the context fills or the model keeps retrying, set Context length in Ollama to 16K, or 32K if memory permits.")
        link("下载 Ollama","Download Ollama","https://ollama.com/download")
        link("调整上下文长度","Adjust context length","https://docs.ollama.com/context-length")
        link("模型说明","Model card","https://ollama.com/library/"+LOCAL_ID)
        link("连接说明","Connection guide","https://docs.ollama.com/openai")
    elif ch=="first":
        intro("从浮窗发送消息，等它显示结果卡片。","Send a message in the floating window and wait for the result card.")
        field("切换已配置的主模型","Switch between configured models","/model")
        field("复制到浮窗并发送","Send from the floating window",PROMPTS[lang+"/hello"])
        text("按 Enter 或点箭头。浮窗收起后，等待「已连接」卡片。show 会展示结果。单独完成任务不会自动弹出正文。",
             "Press Enter or use the arrow. Wait for the Connected card. The show tool displays the result. Finishing the task alone does not pop up the response.")
        field("终端列出模型，查看 models 里的完整名称","Read the full name under models","ch models")
        field("命令行示例","Command-line example",agent_call())
        text("返回的 JSON 里，message 是回复正文。上面这条命令让模型回复 OK。",
             "Read the message field in the JSON result. The command above asks the model to reply OK.")
        text("用你自己的渠道 ID/模型 ID 替换 studio/qwen3:4b。浮窗选择保存在 app.json。命令行使用 --model 或 config.json 的 agent.model。",
             "Replace studio/qwen3:4b with your provider ID/model ID. The desktop selection is saved in app.json. For the CLI use --model or agent.model in config.json.")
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
