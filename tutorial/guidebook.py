"""Shared copy used by the course, captions and the printable follow-along notes.

A command or model address is stored once. The video can zoom into an
individual syllable without changing what a viewer gets from Copy.
"""
from functools import lru_cache
import json

from course import ASSETS, ROUTES, STUDIO

PROJECT = "github.com/MoYeRanqianzhi/CyberHand"
SKILL = "https://raw.githubusercontent.com/MoYeRanqianzhi/CyberHand/main/.agents/skills/cyberhand-install/SKILL.md"
REQUEST = f"Read {SKILL} and install or update CyberHand for me."
CHECK = {"zh": "装好后，请检查 PATH，列出 ch 和 chh 的版本号。",
         "en": "Check PATH, then show me both the ch and chh version numbers."}
TEACH = {"zh": "请按这份安装 Skill，一步一步教我安装。每一步等我确认再继续。",
         "en": "Walk me through this install skill. Wait for my confirmation at each step."}
# A real, unmodified installation receipt remains available for QA. A
# deliberately illustrative number prevents a future viewer from treating
# the release used to test the command as a version they have to install.
SAMPLE_VERSION = "1.1.4514"
OBSERVED = json.loads((ASSETS / "commands.json").read_text(encoding="utf-8"))
RESULTS = {cmd: value.rsplit(" ", 1)[0] + " " + SAMPLE_VERSION if cmd.startswith("ch")
           else ("v" if value.startswith("v") else "") + SAMPLE_VERSION
           for cmd, value in OBSERVED.items()}
NPM = "npm i -g --include=optional --allow-scripts=cyberhand cyberhand"
FALLBACK = NPM.replace("npm ", "npm.cmd ", 1)
WIN = r'.\install.ps1 both -Dir "$HOME\.local\bin"'
UNIX = "sh install.sh both"
WIN_PATH = r"%USERPROFILE%\.local\bin"
UNIX_PATH = "$HOME/.local/bin"
EXPORT = 'export PATH="$HOME/.local/bin:$PATH"'
RELEASES = "https://" + PROJECT + "/releases/latest"
# Cargo ignores prereleases unless asked for a specific version. Let the
# viewer paste today's release into a private shell variable. The fake
# example number belongs to the explanation and never to a Copy button.
# Keep the prompt last so multiline paste cannot consume the next command.
CARGO_TOOLS = ("rustc --version", "cargo --version")
CARGO_READ = "printf 'CyberHand version  ' && read -r cyberhandVersion"
CARGO_SETUP = {
    "win": ("$env:RUSTFLAGS = '-C target-feature=+crt-static'",
            "$cyberhandVersion = Read-Host 'CyberHand version'"),
    "mac": ("export MACOSX_DEPLOYMENT_TARGET=14.0", CARGO_READ),
    "linux": ("export CXXSTDLIB_x86_64_unknown_linux_gnu=''",
              "export RUSTFLAGS='-C link-arg=-l:libstdc++.a'", CARGO_READ),
}
CARGO_INSTALL = 'cargo install --locked --version "$cyberhandVersion" cyberhand'
CARGO_ALIASES = "cyberhand install-aliases"
# Preserve the review-first download commands from docs/install.md as
# well as the single-command installation. Keep their URLs in lockstep.
GET_WIN = f"Invoke-WebRequest {RELEASES}/download/install.ps1 -OutFile install.ps1"
GET_UNIX = f"curl -fsSL {RELEASES}/download/install.sh -o install.sh"
# Both commands use the current release and default per-user directory.
# Run the Windows installer in its own scope. Display wrapping must not
# put copied line breaks inside a download address.
AUTO_WIN = f"& ([scriptblock]::Create((Invoke-RestMethod '{RELEASES}/download/install.ps1'))) both"
AUTO_UNIX = f"curl -fsSL {RELEASES}/download/install.sh | sh -s -- both"
LOCAL = STUDIO["base"]
LOCAL_ID = STUDIO["model"]
# The cloud model has no pre-existing quantization tag. Ollama's local
# relay uses :cloud here, not the -cloud suffix of a versioned tag.
CLOUD_ID = ROUTES["cloud"]["via_local"]
PULL = "ollama pull " + LOCAL_ID
PICK = "ollama list"
SIGN_IN = "ollama signin"
GO_KEY = ROUTES["go"]["session_header"]
CHINA_CODING = "https://open.bigmodel.cn/api/coding/paas/v4"
BEIJING = "https://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"
SINGAPORE = "https://{WorkspaceId}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"
PATHS = [
    ("/responses", "openai-responses"),
    ("/v1/messages", "anthropic-messages"),
    ("/chat/completions", "openai-completions"),
]

@lru_cache(1)
def terminal_receipt():
    """Read the public subset of the actual local model reply.

    Load it only when rendering the terminal insert. The recording tool
    imports these shared command strings before a new take exists.
    """
    return json.loads((ASSETS / "terminal.json").read_text(encoding="utf-8"))


# These are directions, not facsimile sign-in screens. Keep the portal
# separate from its inference host, especially for geographic variants.
STEPS = {
    "openai": ("platform.openai.com", ("项目", "API Keys", "Create new secret key"),
               ("Project", "API keys", "Create new secret key")),
    "claude": ("platform.claude.com", ("工作区", "API Keys", "创建密钥"),
               ("Workspace", "API keys", "Create key")),
    "relay": ("openrouter.ai", ("接入文档", "服务地址和密钥", "模型 ID"),
              ("Setup guide", "Base URL and key", "Model ID")),
    "deepseek": ("platform.deepseek.com", ("开放平台", "API Keys", "创建 API Key"),
                 ("Developer platform", "API keys", "Create a key")),
    "bailian": ("bailian.console.aliyun.com", ("地域和业务空间", "API Key 管理", "创建密钥"),
                ("Region and workspace", "API key management", "Create key")),
    "qwen": ("platform.qianwenai.com", ("北京地域", "密钥管理", "Token Plan 专属密钥"),
             ("Beijing region", "Key management", "Token Plan key")),
    "qwencloud": ("home.qwencloud.com/api-keys", ("订阅账户", "Token Plan", "套餐密钥"),
                  ("Subscription account", "Token Plan", "Plan key")),
    "token": ("bailian.console.aliyun.com", ("Token Plan", "个人套餐或团队席位", "套餐专属密钥"),
              ("Token Plan", "Personal plan or team seat", "Plan key")),
    "coding": ("bailian.console.aliyun.com", ("套餐订单", "Coding Plan", "套餐密钥"),
               ("Subscription order", "Coding Plan", "Plan key")),
    "minimax": ("platform.minimaxi.com", ("开放平台", "密钥管理", "创建 API 密钥"),
                ("Developer platform", "Key management", "Create API key")),
    "glm": ("open.bigmodel.cn", ("开放平台", "API 密钥", "创建密钥"),
            ("Developer console", "API keys", "Create key")),
    "kimi": ("platform.moonshot.cn", ("开发者平台", "API 密钥", "新建密钥"),
             ("Developer platform", "API keys", "Create key")),
    "mimo": ("mimo.mi.com/platform", ("控制台", "按量计费", "创建 API 密钥"),
             ("Console", "Pay as you go", "Create API key")),
    "go": ("opencode.ai", ("控制台", "选择工作区", "确认已订阅 Go"),
           ("Console", "Choose workspace", "Check the Go plan")),
    "cloud": ("ollama.com", ("登录订阅账号", "Settings", "Keys"),
              ("Subscription account", "Settings", "Keys")),
}
