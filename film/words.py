"""Every word in the film. The two languages share a storyboard, not a
translation: each one is written to land on its own. Braces mark the words
that light up in color."""

ZH = {
    "page.before": "没有人在动这个光标。",
    "page.pick": "没有人",
    "page.tail": "在动这个光标。",
    "tag": "给 AI 一双手。",
    "see.speed": "{20 毫秒}，看清一整屏。",
    "see.names": "每个控件，都叫得出{名字}。",
    "see.note": "Windows 双屏实测，长连接截取 2560 × 1600 主屏的中位耗时为 20.38 毫秒，含 JPEG 编码和写盘。",
    "verbs": ["点。", "拖。", "写。", "画。"],
    "paint": "这幅画，是它{一笔一笔}画的。",
    "ask.key": "按下 {Alt + X}。",
    "ask.say": "说出来就行。",
    "ask.voice": "准备好周五的发布会。",
    "prism": "一句话，{许多双手}。",
    "esc.keys": "双击 {Esc}，全部停下。",
    "esc.you": "一切，{你}说了算。",
    "done": "发布会已就绪",
    "done.sum": "6 个窗口，10 双手，1 句话",
    "craft.asm": "为了快，我们连汇编都{亲手写}。",
    "craft.file": "{一个文件}，装下全部。",
    "craft.size": "cyberhand.exe，21.6 MB",
    "agents": "你常用的 Agent，\n现在都{有手了}。",
    "end.open": "开源，今天就能用。",
    "end.url": "github.com/MoYeRanqianzhi/CyberHand",
}

EN = {
    "page.before": "No one is moving this cursor.",
    "page.pick": "No one",
    "page.tail": " is moving this cursor.",
    "tag": "Give AI a hand.",
    "see.speed": "Sees your whole screen in {20 ms}.",
    "see.names": "Knows every control {by name}.",
    "see.note": "20.38 ms median on Windows for a 2560 × 1600 display over a persistent connection, including JPEG encoding and the disk write.",
    "verbs": ["Click.", "Drag.", "Type.", "Draw."],
    "paint": "It painted this. {Stroke by stroke}.",
    "ask.key": "Press {Alt + X}.",
    "ask.say": "Just say it.",
    "ask.voice": "Get Friday’s launch ready.",
    "prism": "{Many hands} make light work.",
    "esc.keys": "Double-tap {Esc}. Everything stops.",
    "esc.you": "{You} always have the last word.",
    "done": "Friday’s launch is ready",
    "done.sum": "6 windows, 10 hands, 1 sentence",
    "craft.asm": "For speed, we even write assembly {by hand}.",
    "craft.file": "{One file}. Everything inside.",
    "craft.size": "cyberhand.exe, 21.6 MB",
    "agents": "The agents you use.\nNow {with hands}.",
    "end.open": "Open source. Available now.",
    "end.url": "github.com/MoYeRanqianzhi/CyberHand",
}

# What an accessibility tree calls the parts of an interface.
ROLES = {
    "zh": {"heading": "标题", "tab": "标签页", "field": "输入框", "figure": "图表", "slider": "滑块", "switch": "开关", "check": "复选框", "button": "按钮"},
    "en": {"heading": "Heading", "tab": "Tab", "field": "Text field", "figure": "Chart", "slider": "Slider", "switch": "Switch", "check": "Checkbox", "button": "Button"},
}

WORDS = {"zh": ZH, "en": EN}
