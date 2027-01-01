# 配置参考

> 工欲善其事，必先利其器。
> ——《论语》

CyberHand 的设置都是用户目录下的几份 JSON 文件，外加少量环境变量。本页逐项列出文件、字段、默认值和校验规则，供查阅时一处看全；各项功能的具体用法，请循表中链接前往对应指南。

只用 `cyberhand use` 直接操作桌面时，无需任何配置。

- [配置目录](#配置目录)
- [config.json](#configjson)
- [models.json](#modelsjson)
- [auth.json](#authjson)
- [app.json](#appjson)
- [个人指令](#个人指令)
- [环境变量](#环境变量)
- [选择模型与推理强度](#选择模型与推理强度)

## 配置目录

默认目录为 `~/.cyberhand/`。设置环境变量 `CYBERHAND_HOME` 可以把配置和任务存储整体迁到别处，取值必须是绝对路径。程序不会从当前工作目录查找配置。旧安装若把设置和会话留在原来的目录，让 `CYBERHAND_HOME` 指向它即可。

| 路径 | 内容 | 读写方 |
| --- | --- | --- |
| `config.json` | CLI 与 Harness 共用的 `agent`、`exec`、`cursor` 和 `stop` 设置 | CLI、Harness 与内核。`use` 只读取 `cursor` 和 `stop` |
| `browser.json` | 可选。[浏览器预设](browser.md#复用设置和初始登录态)及初始登录态的路径 | CLI、Harness 和启用浏览器的 MCP |
| `models.json` | 按渠道定义服务商和模型 | CLI 与 Harness 共用，Harness 模型配置页可编辑 |
| `auth.json` | 可选。按服务商保存本机密钥 | 派发请求时读取，Harness 模型配置页也可管理 |
| `app.json` | Harness 独有的固定会话、快捷键与外观、麦克风、转写、播报、唤醒和闲时压缩设置 | 只有 Harness。CLI 和内核不会创建、解析或修改它 |
| `user-voice.json` | Harness 的认主声样，以 Base64 保存，**未加密** | Harness |
| `skills/` | 可选。放置本地 Skill，例如 `skills/notes/SKILL.md` | 内置 Agent 和 Harness 默认读取 |
| `sessions/` | `use` 与 `exec` 的任务日志 `<UUID>.jsonl`，以及 `exec` 的任务笔记 `<UUID>.sqlite` | CLI |
| `agent/sessions/`、`agent/children/sessions/` | 内置 Agent 的主会话日志与子任务日志 | CLI、Harness |
| `agent/workspaces/<主会话 UUID>/` | 每个主会话的持久工作目录，首次需要时创建 | CLI、Harness |

会话日志和笔记都以明文保存在本机，其中可能有任务内容、录音和屏幕信息，请像对待私人文件一样保管这个目录。日志格式见[会话文件](agent-and-exec.md#会话文件)。

**文件格式**　所有配置文件都接受标准 JSON，还支持 `//` 与 `/* … */` 注释和尾随逗号。同一个对象里不能重复写同名字段，包括转义后相同的名称。遇到重复字段时，程序会提示位置，请合并为一项。每个文件可以选用 `.json` 或 `.jsonc` 扩展名，同名的两种文件并存会报错。文件不存在时使用默认值。

**字段校验**　主配置拒绝未知字段。浏览器预设按需读取，使用 `ch browser get-config` 查看当前生效的非敏感设置。

## config.json

CLI 与 Harness 共用这份文件。下例省略的字段都取默认值。

```json
{
  "agent": {
    "model": "local/vision",
    "effort": "high",
    "shell": false,
    "file_access": "workspace",
    "max_subagents": 4,
    "search": {"base_url": "http://127.0.0.1:8001", "api_key_env": "SEARCH_KEY"},
    "fetch": {"base_url": "http://127.0.0.1:8001", "api_key_env": "FETCH_KEY"},
    "mcp": {"catalog": {"description": "Look up product details", "command": "/opt/catalog/bin/server", "args": ["--stdio"]}},
    "skills": [],
    "disable_default_skills_dir": false
  },
  "exec": {
    "model": "local/vision",
    "vision": "single"
  },
  "cursor": {
    "enabled": true,
    "required": false,
    "name": "CyberHand",
    "detail": "summary"
  },
  "stop": {
    "keys": ["esc", "esc"],
    "interval_ms": 400
  }
}
```

### agent

内置 Agent（`cyberhand agent`）与 Harness 共用的主模型和工具设置。

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `model` | 空 | 主模型，写作 `服务商/模型 ID`。省略时不会借用 `exec.model` |
| `effort` | 无 | 主模型的推理强度，只在所用模型正是 `agent.model` 时生效 |
| `speed` | 无 | `agent.model` 的[推理速度](#推理速度)，与思考强度独立 |
| `ultrahand` | `false` | 鼓励主代理主动把独立工作交给子代理并行处理。沿用当前思考强度和 `max_subagents` 上限。CLI 用 `--ultrahand` 或 `--ultrahand=false` 单次覆盖 |
| `persistent` | `false` | 为声明支持的主模型开启[持续模式](agent-and-exec.md#模型工作目录与权限)。CLI 用 `--persistent` 或 `--persistent=false` 单次覆盖 |
| `shell` | `true` | 是否提供 `shell` 工具。**开启时具有当前系统用户的全部权限。** `--no-shell` 可按次关闭 |
| `shell_program` | `"auto"` | 可选 `auto`、`git-bash`、`pwsh`、`powershell`、`cmd`、`bash`、`sh`，或解释器的绝对路径（不附参数） |
| `file_access` | `"full"` | `full` 允许文件工具访问当前用户有权操作的普通文件；`workspace` 把文件工具、Show 文件和普通交付限制在会话工作目录内 |
| `max_subagents` | `4` | 每次请求中各层子代理与[动态工作流](run.md#动态工作流)共享的并发上限，主代理不占名额。设为 `0` 关闭 `subagent` 和脚本里的子代理、工作流接口，保留 `run` 的前台工具 |
| `search` | 无 | 外部搜索服务，`base_url` 与 `api_key_env` 都必填。所用模型未声明 `web_search` 时，才提供 `websearch` 工具 |
| `fetch` | 无 | 外部网页读取服务，格式同 `search`。省略时 `webfetch` 直接读取公开网页 |
| `mcp` | `{}` | 以服务名为键的 stdio MCP 服务，每项含 `command`（必填）、`args` 和可选的 `description` |
| `skills` | `[]` | 额外加载的 Skill 目录或其上一级目录。只接受绝对路径或以 `~` 表示用户主目录的路径，例如 `~/.agents/skills`。显式指定的目录必须存在 |
| `disable_default_skills_dir` | `false` | 设为 `true` 时跳过默认目录，仍加载 `skills` 中指定的目录和 Harness 内置 Skill |

默认目录是 `~/.cyberhand/skills/`，不存在时自动跳过。设置 `CYBERHAND_HOME` 后，默认目录随之迁到 `CYBERHAND_HOME` 下的 `skills/`，显式路径中的 `~` 仍指向用户主目录。原来写成 `"skills": ["skills"]` 的配置，删除这一项即可使用默认目录。其他相对路径需要改成完整路径。

`shell_program` 设为 `auto` 时，Windows 依次查找 Git Bash、PowerShell 7、Windows PowerShell 和 cmd，macOS 和 Linux 优先 Bash，找不到时用 sh。自定义解释器按文件名识别 PowerShell 和 cmd，其他程序须支持 `-c`。`file_access` 不限制 Shell、MCP 或桌面操作，工作目录也不能隔离这些进程的系统权限。各项行为详见[模型、工作目录与权限](agent-and-exec.md#模型工作目录与权限)和[搜索、MCP 与 Skill](agent-and-exec.md#搜索mcp-与-skill)。

### exec

`cyberhand exec` 使用这里的执行模型。配置的模型至少支持一种桌面输入方式时，内置 Agent 和 [`cyberhand run` 脚本](run.md#把一个步骤交给执行模型)也可以通过 `computer_exec` 委托桌面任务。委托沿用下列配置，脚本不能单独覆盖。

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `model` | 空 | 执行模型，`--model` 优先 |
| `effort` | 无 | 推理强度，只在所用模型正是 `exec.model` 时生效 |
| `speed` | 无 | `exec.model` 的[推理速度](#推理速度)，包括从 Agent 和脚本委托的 HTTP 任务 |
| `vision` | `"continuous"` | 画面发送方式：`continuous`、`single` 或 `on-demand`，`--vision` 优先。见[观察方式与画面传输](agent-and-exec.md#观察方式与画面传输) |

### cursor

Agent 光标的显示策略，适用于 Windows、macOS 与 X11。Wayland 始终使用系统指针。

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `enabled` | `true` | 是否显示 Agent 光标。`--no-cursor` 可按次隐藏 |
| `required` | `false` | 强制显示并拒绝 `--no-cursor`。开启后无法在 Wayland 上开始任务 |
| `smooth` | `false` | 独立 CLI 在坐标手势前平滑移动真实鼠标。`--smooth` 或 `--smooth=false` 可按次覆盖 |
| `name` | 空，显示为 `CyberHand` | 光标标签上的名称 |
| `detail` | `use` 为 `"name"`，Agent、Harness 与 `exec` 为 `"summary"` | 依次可选 `pointer` 仅指针、`name` 加名称、`title` 再加标题、`summary` 再加当前工作。显式设置对各入口生效，`--cursor-detail` 可按次覆盖 |

Harness 另有自己的流光主光标和平滑移动开关，见 [app.json](#appjson)。光标样式详见 [Agent 光标与平滑移动](desktop-control.md#agent-光标与平滑移动)。

### stop

停止手势，适用于 Windows、macOS 与 X11。Wayland 没有全局按键监听。

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `keys` | `["esc", "esc"]` | 按顺序单独按下的键，1 至 32 个，名称沿用 `press` 的单键写法，不能用 `+` 组合 |
| `interval_ms` | `400` | 相邻两次按下的最大间隔，单位毫秒，须为正整数 |

例如 `["f8", "f9", "f8"]` 表示依次按下 F8、F9、F8。修改 Harness 的唤醒键不会改变这里的停止手势。每次创建或恢复任务时，服务都会重新读取 `cursor` 和 `stop`。停止行为详见[安全停止与人工接管](desktop-control.md#安全停止与人工接管)。

### 早期写法

早期版本直接在 `config.json` 中写 `default` 和内联的 `models`，这种写法仍然可用。内联模型以配置中的名称引用，不带渠道前缀。不要同时设置 `default` 和 `exec.model`。

内联模型只填 `base_url` 时默认仅接受文字。要上传图片，请显式加入 `"input":["text","image"]`。省略 `input` 时，旧式 `image_url` 或 `jpeg_stream_url` 会启用图片输入，`supports_skydive: true` 会启用图片和视频输入。完整的 `image_url` 使用旧版 Chat 动作行协议，`models.json` 中的条目使用原生函数调用。

## models.json

模型目录初始为空。每个渠道对应 `providers` 中的一项，模型写在该渠道的 `models` 数组里。仅设置密钥、环境变量或主模型 ID 不会创建渠道。安装了 Harness 后，运行 `chh providers` 或在浮窗输入 `/providers`，可以[直接在窗口中编辑](harness.md#渠道与模型)。在窗口中设为主模型只更新 `app.json`，CLI 仍按 `config.json` 或命令参数选择模型。

下例的 `local/vision` 供前文的主模型和执行模型共用。请将地址、模型 ID 和能力改为实际部署的值。

```json
{
  "providers": {
    "local": {
      "api": "openai-completions",
      "base_url": "http://127.0.0.1:8000/v1",
      "api_key_env": "CYBERHAND_MODEL_KEY",
      "models": [
        {
          "id": "vision",
          "input": ["text", "image"],
          "output": ["text"],
          "tools": true,
          "efforts": ["low", "high", "max"],
          "default_effort": "low"
        },
        { "id": "judge", "type": "decision", "input": ["text", "image"], "output": ["text"] },
        { "id": "paint", "type": "image", "input": ["text", "image"], "output": ["image"] },
        { "id": "speak", "type": "tts", "api": "openai-tts", "input": ["text"], "output": ["audio"] },
        { "id": "listen", "type": "asr", "api": "openai-asr", "input": ["audio"], "output": ["text"] },
        { "id": "film", "type": "video", "input": ["text", "image"], "output": ["video", "audio"] },
        {
          "id": "omni",
          "type": "omni",
          "api": "openai-completions",
          "input": ["text", "image", "audio", "video"],
          "output": ["text", "image", "audio", "video"]
        }
      ]
    }
  }
}
```

**命名与继承**　用 `渠道 ID/模型 ID` 引用模型。渠道 ID 不能为空或包含 `/`，模型 ID 可以含 `/`，同一渠道内不可重复。模型默认沿用渠道的协议和连接设置，单独填写的字段优先。只在 `auth.json` 保存密钥、设置环境变量或选择模型，都不会创建渠道或模型。

### 服务商字段

| 字段 | 说明 |
| --- | --- |
| `api` | 该服务商下模型的默认协议，单个模型的 `api` 优先 |
| `base_url` | 服务地址。HTTP 请求会在其后自动追加协议路径 |
| `api_key_env` | 存放密钥的环境变量名 |
| `session_header` | 可选。服务需要任务标识时使用的自定义 `X-` 请求头，例如 `x-session-id`，只传 CyberHand 的任务 UUID |
| `models` | 模型数组，字段见下文 |

### 接口协议

**协议只由 `api` 字段决定。** 服务商可以任意命名，服务商名称和模型 ID 都不影响协议。`asr` 类型必须使用 `-asr` 协议，`tts` 类型必须使用 `-tts` 协议，语音协议也只能用于对应类型。

| `api` | 模型类型 | 接口与追加到 `base_url` 的路径 | 推理强度与请求字段 |
| --- | --- | --- | --- |
| `openai-completions`（默认） | `chat`、`omni` | Chat Completions，`/chat/completions` | 强度字段 `reasoning_effort`。听写用 `input_audio`，播报用 `modalities` 和 `audio` |
| `openai-responses` | `chat`、`omni` | Responses，`/responses` | 强度字段 `reasoning.effort`。支持 `input_audio.audio_url` 的部署可听写，暂不支持播报 |
| `anthropic-messages` | `chat`、`omni` | Messages，`/v1/messages` | 选 `none` 时只发送 `thinking.type = "disabled"`。其他指定等级用 `output_config.effort`，同时启用自适应思考 |
| `qwen-realtime` | `chat`、`omni` | 完整 WSS 地址，追加 `model` 查询参数 | 不支持推理强度和托管搜索。`audio` 接收完整录音，`live_audio` 的输入和输出分别启用实时麦克风和流式播报，见[千问实时](harness.md#千问实时通话与屏幕共享) |
| `openai-asr` | `asr` | `/audio/transcriptions` | 上传 `file` 和 `model` |
| `deepseek-asr` | `asr` | 官方根地址追加 `/v1/tools/asr`，兼容网关追加 `/tools/asr` | 只上传 `file` |
| `elevenlabs-asr` | `asr` | `/v1/speech-to-text` | 上传 `file`、`model_id`，关闭时间戳 |
| `openai-tts` | `tts` | `/audio/speech` | 发送 `input`、`model`、`voice`，请求 PCM |
| `deepseek-tts` | `tts` | 官方根地址追加 `/v1/tools/tts`，兼容网关追加 `/tools/tts` | 发送 `text`、`voice_id`，请求 PCM |
| `elevenlabs-tts` | `tts` | `/v1/text-to-speech/{voice}/stream` | 音色用 ID，发送 `text`、`model_id`，请求 `pcm_24000` |

`openai-completions` 按 `delta.tool_calls[].index` 合并流式工具调用。首帧的 `arguments` 可以为空字符串，后续帧只需发送索引和参数片段。中间帧的 `finish_reason` 可以是 `null`、空字符串或省略。流中省略 `type` 时，仍须提供完整的调用 ID、函数名和 JSON 对象参数。只有收到 `finish_reason: "tool_calls"` 和 `[DONE]`，并通过整批校验后，CyberHand 才会执行工具。

`base_url` 的填法因协议而异：

- **OpenAI 兼容协议**　保留服务要求的版本前缀，例如 `http://127.0.0.1:8000/v1`。
- **Anthropic Messages**　填服务根地址，省略 `/v1`，例如 `https://api.anthropic.com`。使用网关时保留其路径前缀，填 `https://gateway.example.com/anthropic` 就会请求 `/anthropic/v1/messages`。多个模型共用一个以 `/v1` 结尾的网关地址时，版本段只会出现一次。
- **ElevenLabs**　填服务根地址，例如 `https://api.elevenlabs.io`。转写和播报都保留网关路径前缀，已有的 `/v1` 不会重复追加。
- **DeepSeek**　官方的转写、播报、搜索和抓取都可以填 `https://api.deepseek.com`，地址末尾已有 `/v1` 或 `/v1/tools` 也可以。使用语音模型时，先在 `models.json` 声明渠道地址和模型，再在 `app.json` 引用其 ID。见 [DeepSeek 语音配置示例](harness.md#选择转写与播报模型)。
- **千问实时**　填部署的完整 WSS 路径，省略 `?model=...`。CyberHand 只追加模型参数，保留部署或网关指定的域名和路径。

配置密钥后，Anthropic Messages 请求使用 `x-api-key`，ElevenLabs 的转写和播报使用 `xi-api-key`。其余模型协议以及 Skydive、实时 JPEG 连接使用 `Authorization: Bearer …`。远端 HTTP 接口必须使用 HTTPS，实时连接使用 WSS，本机回环地址可用 HTTP 或 WS。HTTP 请求不跟随重定向。

### 模型字段

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `id` | 必填 | 部署中的模型 ID。在目录中以 `服务商/ID` 引用 |
| `name` | 同 `id` | 显示名 |
| `type` | `chat` | 可扩展的模型类别。`chat` 与 `omni` 是语言模型，`asr` 与 `tts` 是专用语音模型，`decision`、`image`、`video` 等类别可用来描述目录 |
| `api` | 服务商的 `api`，再缺省则为 `openai-completions` | 见[接口协议](#接口协议) |
| `input`、`output` | `["text"]` | 分别声明支持的模态：`text`、`image`、`audio`、`video`、`live_audio`、`live_video`。列表不能为空，也不能重复 |
| `tools` | `chat`、`omni` 为 `true`，其余为 `false` | 是否支持原生工具调用 |
| `efforts` | `[]` | 部署支持的推理强度。支持关闭思考时加入 `"none"` |
| `speeds` | `[]` | 当前部署实际支持的[速度档位](#推理速度)，未声明时隐藏选项 |
| `default_speed` | 无 | 必须在 `speeds` 中。省略或 `null` 时不额外指定速度 |
| `supports_persistent` | `false` | 仅当部署支持 Responses 持续推理、托管时钟、文字输入输出和工具调用时设为 `true`。请勿将 `persistent` 写进 `efforts` |
| `default_effort` | 见[选择模型与推理强度](#选择模型与推理强度) | 必须是 `efforts` 中的一项。设为 `null` 表示交给服务决定 |
| `context_window` | 无 | 上下文窗口，单位 token。未声明时，压缩按 65,536 估算 |
| `max_tokens` | 无 | 输出上限 |
| `cost` | 未知 | 每百万 token 的价格：`input`、`output`、`cache_read`、`cache_write`。未填表示未知，而不是免费 |
| `cache_ttl_minutes` | 无 | 服务商公布的缓存有效期，供 Harness 的[闲时压缩](harness.md#闲时压缩)使用。单独设置不会发起任何请求 |
| `web_search` | `false` | 启用该部署的服务端搜索 |
| `supports_skydive`、`skydive_url` | `false`、空 | Skydive 视频流的能力声明和完整地址，`input` 还须包含 `video` |
| `jpeg_stream_url` | 空 | 持续 JPEG 所用的 WebSocket 地址，服务须兼容 Realtime 文本输出和 `input_image` |
| `base_url`、`api_key_env`、`session_header` | 继承服务商 | 单个模型可以覆盖 |

数值字段 `context_window`、`max_tokens` 与 `cache_ttl_minutes` 须为正数，价格不能为负。

**能力要求**　`exec` 要求文本输入和文本输出。HTTP 模式还需要工具调用，坐标操作需要图片输入，或在 Skydive 下支持视频输入。Harness 的转写和播报既可用专用的 `asr`、`tts` 服务，也可用具备相应能力的语言模型。目录可以描述图片、语音和视频生成模型，但图片和视频生成接口尚未实现。

**协议的实际承载**　模态是否可用，同时取决于 `input` 声明和协议实现。`anthropic-messages` 目前只发送文本和图片；视频输入只在 `openai-completions` 上发送；`live_audio` 与 `live_video` 只用于 `qwen-realtime`。`qwen-realtime` 不支持 `web_search` 和 `efforts`，设置了会报错。各协议支持的媒体格式见[附件与语音指令](agent-and-exec.md#附件与语音指令)。

**凭据**　密钥优先取 `api_key_env` 指定的环境变量；变量未设置时，读取 [auth.json](#authjson) 中该服务商的条目。无需认证的本机服务可以两者都省略。不要把密钥写进 URL，也不要提交到仓库。

模型单独指定不同的服务地址、`skydive_url` 或 `jpeg_stream_url` 时，不继承渠道的密钥变量，也不会读取 `auth.json`。`config.json` 中的内联模型也不读取渠道密钥。这些模型需要认证时，请在模型中单独指定 `api_key_env`。更换渠道地址前，请确认密钥可用于新服务。

## auth.json

可选文件，按服务商名称保存本机密钥。`cyberhand models` 和 `/model` 不读取密钥。Harness 的模型配置页会读取这份文件，以便显示密钥是否已保存，并允许替换或清除密钥。

```json
{"local": {"api_key": "在本机填写"}}
```

环境变量优先于这份文件。请确保它只有本人可读。密钥须直接写入，CyberHand 不会通过执行命令获取密钥。仅有密钥、没有同名渠道时，配置页会拒绝新建同名渠道，避免将旧密钥交给新地址。可选用新的渠道 ID，或先核对旧密钥的用途再手动整理配置。

## app.json

Harness 专属的桌面选项，CLI 和内核不会读取。主模型目录和凭据仍与 CLI 共用 `models.json`、`auth.json`。

在 Harness 的设置菜单、指令或 `chh` 子命令中修改选项时，程序写回原来的 `app.json` 或 `app.jsonc`，保留其他字段和注释。按 S 或加 `--temporary` 的改动只在本次运行有效，`/reload` 或重启后恢复文件中的设置。手动编辑后用 `/reload` 或 `chh reload` 重新读取。

```json
{
  "model": "gateway/omni",
  "efforts": {"gateway/omni": "high"},
  "wake": {"keys": ["alt+x"], "interval_ms": 400},
  "attach": null,
  "glass_cursor": true,
  "glass_annotations": true,
  "smooth_pointer": true,
  "keep_open_after_send": false,
  "auto_record_next_turn": false,
  "microphone": null,
  "speech": {"model": "gateway/omni", "voice": "coral"},
  "transcription": {"model": "gateway/listen"},
  "voice_wake": {"enabled": false, "url": "ws://127.0.0.1:8765/v1/wake", "keywords": "你好赛博"},
  "idle_compact": {"before_minutes": 5, "min_tokens": 16384, "allow_cache_ttl_under_10_minutes": false}
}
```

| 字段 | 默认值 | 说明 | 详见 |
| --- | --- | --- | --- |
| `model` | 沿用 `agent.model` | Harness 的主模型 | [会话与指令](harness.md#会话与指令) |
| `speeds` | `{}` | 各模型的速度，如 `{"example/main":"fast"}`。`null` 恢复模型默认值 | [推理速度](#推理速度) |
| `efforts` | `{}` | 各模型的思考强度，例如 `{"example/main": "high"}`。写 `null` 表示使用模型的默认强度 | [会话与指令](harness.md#会话与指令) |
| `ultrahand` | 继承 `agent.ultrahand` | 是否鼓励主代理并行协作 | [模型与思考强度](harness.md#模型与思考强度) |
| `persistent` | 继承 `agent.persistent` | 在支持的主模型上启用持续模式。切换到其他模型时保留偏好 | [模型与思考强度](harness.md#模型与思考强度) |
| `pinned_session` | 无 | 固定主会话的完整 UUID，首次接受任务时自动写入 | [会话与指令](harness.md#会话与指令) |
| 14 个快捷键字段 | 见快捷键表 | `wake`、`focus`、`dismiss`、`dismiss_all`、`hide_all`、`force_stop`、`attach`、`toggle_input`、`voice_once`、`pause_recording`、`resume_recording`、`retake_recording`、`quote`、`snip`。每项为 `{"keys": [...], "interval_ms": 400}`，设为 `null` 即关闭。`quote` 与 `snip` 默认不绑定 | [快捷键与外观](harness.md#快捷键与外观) |
| `glass_cursor` | `true` | 坐标操作使用流光主光标 | [快捷键与外观](harness.md#快捷键与外观) |
| `glass_annotations` | `true` | 批注使用流光效果 | [快捷键与外观](harness.md#快捷键与外观) |
| `traffic_lights` | macOS 为 `true`，其他平台为 `false` | 在窗口左上角显示半透明彩色玻璃按钮，只显示当前窗口可用的操作 | [浮窗位置与玻璃效果](harness.md#浮窗位置与玻璃效果) |
| `uniform_text` | `false` | 开启后文字统一使用系统主题对应的深色或浅色，关闭时根据背景明暗自动调整 | [浮窗位置与玻璃效果](harness.md#浮窗位置与玻璃效果) |
| `frosted_glass` | `false` | 开启磨砂背板，减弱玻璃下方的画面细节 | [浮窗位置与玻璃效果](harness.md#浮窗位置与玻璃效果) |
| `smooth_pointer` | `true` | 坐标操作前平滑移动系统鼠标 | [快捷键与外观](harness.md#快捷键与外观) |
| `keep_open_after_send` | `false` | 发送文字或原声后保留浮窗 | [语音输入与转写](harness.md#语音输入与转写) |
| `auto_record_next_turn` | `false` | 原声对话中，回复播完后自动开始下一段录音 | [语音输入与转写](harness.md#语音输入与转写) |
| `microphone` | `null` | 系统麦克风设备 ID。`null` 表示每次录音时跟随系统默认设备 | [语音输入与转写](harness.md#语音输入与转写) |
| `transcription` | 无，即关闭 | `{"model": "服务商/ID"}`，或自定义接口 `{"url": …, "api_key_env": …}` | [选择转写与播报模型](harness.md#选择转写与播报模型)　[整段与流式转写](harness.md#整段与流式转写) |
| `speech` | 无，即关闭 | `{"model": "服务商/ID", "voice": "音色"}`，两项都必填 | [语音播报与语音唤醒](harness.md#语音播报与语音唤醒) |
| `voice_wake` | 无，即关闭 | `url` 与 `keywords` 必填；`enabled` 默认 `false`；可选 `turn_url` 与 `api_key_env` | [语音播报与语音唤醒](harness.md#语音播报与语音唤醒) |
| `idle_compact` | 无，即关闭 | `before_minutes` 默认 5，`min_tokens` 默认 16384，`allow_cache_ttl_under_10_minutes` 默认 `false`。写空对象 `{}` 即采用这些默认值 | [闲时压缩](harness.md#闲时压缩) |

全局快捷键和流光光标只在 Windows、macOS 与 X11 上生效。Wayland 保留已保存的设置，但不注册全局按键。

## 个人指令

可选的个人指令文件位于 **`~/cyberhand/AGENTS.md`**。注意目录名没有前导点，也不受 `CYBERHAND_HOME` 影响。

文件须为 UTF-8，最多 4 MiB，缺失或只含空白时跳过。每次请求读取一次，子代理共享同一份指令，恢复会话时重新读取。指令会发送给主模型及所有子代理。CyberHand 不会创建这个文件，也不会扫描启动目录里的项目指令。

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `CYBERHAND_HOME` | 配置与数据的根目录，必须是绝对路径。CLI、MCP 与 Harness 应使用同一个值 |
| `CYBERHAND_SESSION` | 未给出 `--session` 或 `--continue` 时选用的任务或会话 UUID。`cyberhand mcp` 忽略它 |
| `CYBERHAND_BROWSER_CONTROLLER` | CLI 浏览器控制者标识。在同一目录运行多个客户端时分别设置 |
| `CYBERHAND_BROWSER_SESSION` | `ch browser` 和 `ch run` 默认使用的浏览器会话名 |
| `CODEX_THREAD_ID`、`CODEX_SESSION_ID`、`PI_SESSION_ID`、`OPENCODE_SESSION_ID`、`CLAUDE_CODE_SESSION_ID`、`GEMINI_SESSION_ID`、`DSH_SESSION_ID` | 调用方会话标识。`--continue` 依次检查，用来找回当前调用方对话的最近任务 |
| `api_key_env` 所指的变量 | 模型、搜索、抓取、转写和语音唤醒服务的密钥，例如上例的 `CYBERHAND_MODEL_KEY` |
| `CYBERHAND_HARNESS_EXE` | 由 Harness 为内置 Agent 的 `shell` 工具设置，指向当前运行的 Harness 程序 |
| `XDG_SESSION_TYPE`、`WAYLAND_DISPLAY` | Linux 据此选择 Wayland 或 X11 后端。显式的 `XDG_SESSION_TYPE=wayland` 或 `x11` 优先，否则根据 `WAYLAND_DISPLAY` 判断 |
| `DISPLAY`、`XAUTHORITY` | X11 连接。会过滤环境变量的 MCP 客户端需要转发它们 |
| `TMPDIR` | Linux 和 macOS 截图临时目录的起点，未设置时使用 `/tmp` |

测试脚本另用 `CYBERHAND_TEST_URL`、`CYBERHAND_TEST_KEY` 等变量，见[自动化与实机测试](benchmarks.md#自动化与实机测试)。

## 推理速度

在 `models.json` 的单个模型里声明部署实际支持的档位。下例假设该部署支持四档速度，默认走标准档。请按模型和渠道的实际支持情况选填，尤其是 `ultrafast`。

```json
{
  "id": "example-model",
  "api": "openai-responses",
  "speeds": ["standard", "fast", "ultrafast", "flex"],
  "default_speed": "standard"
}
```

| 协议 | 发给服务的参数 |
| --- | --- |
| `openai-completions`、`openai-responses` | `service_tier`。标准档 `standard` 发送 `default`，快速档 `fast` 发送 `priority`，`ultrafast` 和 `flex` 按原名发送 |
| `anthropic-messages` | `speed`。按部署支持情况选择 `standard` 或 `fast`。使用 `fast` 时附加 `anthropic-beta: fast-mode-2026-02-01` |

有些服务通过不同的模型 ID 区分速度。此时把它们分别定义为模型，省略 `speeds` 和 `default_speed`，用 `/model` 切换。部分服务为不同速度分别缓存输入，切换后首次请求可能无法命中原有缓存。

兼容网关的其他档位原样发送。档位名以小写字母开头，可含小写字母、数字、下划线和连字符。`default` 保留给重置指令。不同服务和账户支持的档位、价格和限额可能不同，指定的档位只表示请求偏好。`agent` 和 `exec` 的运行结果中，`speed` 是请求值。服务回报了实际档位时，`reported_tier` 会保留最近一轮返回的原始标识。例如请求 `fast`，服务可能回报 `default`。没有回报时省略该字段。用量估算沿用模型的 `cost`，不另算加速溢价。WebSocket 实时语音、Skydive、实时 JPEG 和独立语音服务不使用这项设置。

单次执行可用 `cyberhand agent --speed fast "检查报告"` 或 `cyberhand exec --vision single --speed standard "读取窗口标题"`。未指定时，依次采用同一模型的 `agent.speed` 或 `exec.speed`、模型的 `default_speed`。都没设置就省略速度字段。速度与 `effort`、持续模式和 Ultrahand 独立。新子代理使用相同模型时继承当前速度，换模型后使用对应模型的默认值。

Harness 先看 `app.json` 中对应模型的 `speeds` 条目。没有条目时才继承同一模型的 `agent.speed`。用 `/speed default` 写入 `null` 可跳过 CLI 设置并恢复 `default_speed`。运行中切换的生效时机见[会话与指令](harness.md#会话与指令)。

## 选择模型与推理强度

`cyberhand models` 离线列出已配置的模型与默认选择，隐藏连接地址和凭据。完成上面的 `local/vision` 配置后，可先核对列表，再执行任务。

```sh
cyberhand models
cyberhand exec --model local/vision --vision single --effort low "查看当前文档的标题"
```

模型和推理强度按下表的顺序取第一个可用值。

| 入口 | 模型 | 推理强度 |
| --- | --- | --- |
| `cyberhand exec` | `--model`，否则 `exec.model` | `--effort`，再到 `exec.effort`（仅当模型正是 `exec.model`），最后是模型的 `default_effort` |
| `cyberhand agent` | `--model`，否则 `agent.model`，不借用 `exec.model` | `--effort`，再到 `agent.effort`（仅当模型正是 `agent.model`），最后是模型的 `default_effort` |
| Harness | `app.json` 的 `model`，否则 `agent.model` | `app.json` 中该模型的 `efforts` 条目；没有条目时，只有与 CLI 主模型相同的模型继承 `agent.effort`；最后是模型的 `default_effort` |

切换到其他模型时，沿用新模型自己的默认值。指定的强度必须出现在该模型的 `efforts` 中，否则会报错，以免拼写错误悄悄换成更贵的档位。Skydive 与实时 JPEG 暂不接收推理强度。

**关闭思考**　如果部署支持关闭思考，在模型中声明 `"efforts":["none","low","high"]`，只保留实际支持的等级。单次执行用 `--effort none`，固定使用可设 `"effort":"none"`，要让该模型默认关闭则设 `"default_effort":"none"`。Chat Completions 和 Responses 分别在 `reasoning_effort` 和 `reasoning.effort` 中发送 `"none"`。Messages 发送 `{"thinking":{"type":"disabled"}}`，省略 `output_config.effort`。

`default_effort` 可以指定 `efforts` 中的一级，也可以写 `null` 交给服务决定。省略时，部分 OpenAI 兼容模型会采用 Codex 模型目录中的默认级别，例如 `gpt-6.3-astra` 用 `low`，`gpt-6-sol` 用 `medium`；只有完整 ID 匹配、且该部署在 `efforts` 中声明了这一级时才会生效。其他自定义模型省略时由服务决定。用 `cyberhand models` 查看解析后的默认值，`chh effort` 还会显示 Harness 当前生效的级别。
