"""Shared copy used by the course, captions and the printable follow-along notes.

A command or model address is stored once. The video can zoom into an
individual syllable without changing what a viewer gets from Copy.
"""
from pathlib import Path
import json

from course import ASSETS, LESSONS, ROUTES

PROJECT = "github.com/MoYeRanqianzhi/CyberHand"
SKILL = "https://raw.githubusercontent.com/MoYeRanqianzhi/CyberHand/main/.agents/skills/cyberhand-install/SKILL.md"
REQUEST = f"Read {SKILL} and install or update CyberHand for me."
CHECK = {"zh": "装好后，请检查 PATH，列出 ch 和 chh 的版本号。",
         "en": "Check PATH, then show me both the ch and chh version numbers."}
TEACH = {"zh": "请按这份安装 Skill，一步一步教我安装。每一步等我确认再继续。",
         "en": "Walk me through this install skill. Wait for my confirmation at each step."}
RESULTS = json.loads((ASSETS / "commands.json").read_text(encoding="utf-8"))
NPM = "npm i -g --include=optional --allow-scripts=cyberhand cyberhand"
FALLBACK = NPM.replace("npm ", "npm.cmd ", 1)
WIN = r'.\install.ps1 both -Dir "$HOME\.local\bin"'
UNIX = "sh install.sh both"
WIN_PATH = r"%USERPROFILE%\.local\bin"
UNIX_PATH = "$HOME/.local/bin"
EXPORT = 'export PATH="$HOME/.local/bin:$PATH"'
RELEASES = "https://" + PROJECT + "/releases/latest"
LOCAL = "http://127.0.0.1:11434/v1"
LOCAL_ID = "qwen3:4b"
CLOUD_ID = ROUTES["cloud"]["model"] + "-cloud"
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
