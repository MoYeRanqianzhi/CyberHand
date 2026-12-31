"""A readable code walkthrough driven by the same objects as Copy.

The camera looks into a single valid document, never a hand-edited excerpt
with missing commas. It moves down for the model and back up for the
optional environment variable. Smaller files stay fully visible.
"""
from dataclasses import replace
from functools import lru_cache
import re

from art import BLUE, INK, R, TEAL, VIOLET, box, label, paint, step
from board import command, editor_insert, folio, panel, spread, terminal_font
from course import CATALOG
from examples import (DEMO, FOLDER, KEY_PLACEHOLDER, VARIABLE, WIN_FOLDER, code,
                      files, models, selection)
from ink import guide
from stage import section
from tray import popup


@lru_cache(8)
def document(filename,variable):
    """Match both quoted values and field names, keeping every comma."""
    obj=models(DEMO,VARIABLE) if variable else files(DEMO)[filename]
    result=[]
    for line in code(obj).splitlines():
        runs=[]
        for part in re.finditer(r'"[^"]*"|true|false|[^"tf]+',line):
            word=part[0]
            if line[part.end():].startswith(":"):
                color=BLUE
            elif word in ("true","false") or word=='"'+KEY_PLACEHOLDER+'"':
                color=VIOLET
            elif word.startswith('"'):
                color=TEAL
            else:
                color=INK
            runs.append((part.start(),word,color))
        # The screen never drops punctuation, spaces, or a quoted name.
        assert "".join(r[1] for r in runs)==line and line.isascii()
        result.append((line,runs))
    return result


def window(c,s,filename,focus,*,model=False,variable=False):
    """Show seven or eight lines of code at a time, on a 1080p canvas.

    focus contains a spoken fraction, a unique key, and the optional word
    underlined on that line. All coordinates derive from the copy text.
    """
    t,d=s.sec,s.duration
    lines=document(filename,variable)
    long=len(lines)>7
    x,y,w,h=panel(c,s,(669.,150.,1157.,761.),47.)
    label(c,filename,x+62,y+87,46,664,INK)
    c.drawLine(x+48,y+127,x+w-48,y+127,paint(0x8ba6d5,.43,1.5))
    size=37.5 if long else 43.
    font=terminal_font(size)
    unit=font.measureText("M")
    gap=71. if long else 84.
    left=x+57
    assert unit*max(len(line) for line,_ in lines)<w-105
    if long:
        # Keep the brace before "models" in the first shot. The camera
        # pans to the ID and every capability in one continuous move.
        delta=step(-.04,d*.235,t) if model else 0.
        first=y+198.-delta*5.*gap
        if variable:
            # Leave the issuer and the name of the credential together.
            first-=gap*step(.09*d,.33*d,t)
    else:
        first=y+459.-gap*(len(lines)-1)/2
    c.save()
    c.clipRect(R(x+23,y+147,w-46,h-180),True)
    cues=[]
    for j,(time,field,word) in enumerate(focus):
        i=next(i for i,(text,_) in enumerate(lines) if '"'+field+'":' in text)
        src=lines[i][0]
        start=src.index(word) if word else src.index(field)
        end=start+len(word if word else field)
        yy=first+i*gap
        at=d*time
        duration=min(.70,d*((focus[j+1][0] if j+1<len(focus) else .98)-time)*.62)
        limit=d*focus[j+1][0] if j+1<len(focus) else d+1.
        alpha=step(at-.35,at-.01,t)*(1.-step(limit-.34,limit-.06,t))
        box(c,x+36,yy-size*1.12,w-72,1.55*size,15.,BLUE,.079*alpha)
        cues.append((left+start*unit,yy+11.,unit*(end-start),at,duration,limit))
    for i,(text,runs) in enumerate(lines):
        yy=first+i*gap
        if yy<y+115 or yy>y+h+33:
            continue
        # Soften the last partial line at either end of the lens.
        alpha=step(y+147,y+193,yy)*(1.-step(y+h-83,y+h-25,yy))
        for column,word,color in runs:
            c.drawString(word,left+column*unit,yy,font,paint(color,alpha))
    c.restore()
    for j,(xx,yy,ww,at,duration,limit) in enumerate(cues):
        # One pen, even where two spoken field names follow in quick
        # succession. Each finished underline fades before the next one.
        if t<at-.65 or t>limit:
            continue
        opacity=1.-step(limit-.33,limit-.045,t)
        guide(c,"line",(xx,yy,ww,3.),t,at,duration,j,tip=t<limit-.44 and
              (not j or t>=at-.44),
              opacity=opacity,size=4.6,lift=.03,incoming=(xx+33,yy+43))


def reload(c,s):
    z,t,d=s.zh,s.sec,s.duration
    # Both options have the same effect. A clean cut avoids implying
    # that Reload asks for the slash command as a confirmation.
    if t<.601*d:
        section(c,s,"托盘菜单" if z else "Tray menu",
                "重新读取配置" if z else "Reload\nconfiguration",
                "等任务结束" if z else "Wait for tasks to finish")
        at=.487*d
        popup(c,s,"show" if t<at-.55 else "reload",at)
    else:
        begin=round(.601*d*s.fps)
        sub=replace(s,first=s.first+begin,sec=t-begin/s.fps,frames=s.frames-begin)
        editor_insert(c,sub,"reload","也可以在浮窗里输入" if z else "Or use the floating window",
                      "/reload    +    Enter",.35)


def draw(c,s,op):
    z=s.zh
    demo=CATALOG[DEMO]
    if op=="home":
        spread(c,s,"打开配置目录" if z else "Open your settings folder",[
            ("Windows",WIN_FOLDER),("macOS  /  Linux",FOLDER),
            ("CYBERHAND_HOME","自定义目录优先" if z else "Overrides the default folder")],
            columns=626.)
    elif op=="safe":
        folio(c,s,".cyberhand","",("没有目录就新建","备份已有文件","只合并要改的字段") if z else
              ("Create the folder if needed","Back up existing files","Merge just the fields you need"),
              "保留原配置" if z else "Keep your\nsettings")
    elif op=="provider":
        section(c,s,"DeepSeek","配置渠道" if z else "Add a provider",DEMO,
                "协议和服务地址" if z else "Protocol and base URL")
        window(c,s,"models.json",[(.397,"providers",""),(.597,DEMO,""),
                                  (.781,"api",demo["api"]),(.882,"base_url",demo["base"])])
    elif op=="model":
        section(c,s,"DeepSeek","添加模型" if z else "Add a model",demo["model"],
                "输入、输出和工具" if z else "Inputs, outputs and tools")
        window(c,s,"models.json",[(.243,"id",demo["model"]),(.425,"input",'["text", "image"]'),
                                  (.575,"output",'["text"]'),(.794,"tools","true")],model=True)
    elif op=="key":
        section(c,s,"DeepSeek","单独存密钥" if z else "Store the key",
                "渠道名一致" if z else "Match the provider ID",
                "替换引号内的占位符" if z else "Replace the placeholder\ninside the quotes.")
        window(c,s,"auth.json",[(.32,DEMO,""),(.62,"api_key",KEY_PLACEHOLDER)])
    elif op=="env":
        section(c,s,"DeepSeek","或用环境变量" if z else "Or use an\nenvironment variable",
                VARIABLE,"只填变量名" if z else "Enter the name only.")
        window(c,s,"models.json",[(.404,"api_key_env",""),(.645,"api_key_env",VARIABLE)],variable=True)
    elif op in ("cli","app"):
        app=op=="app"
        if app:
            section(c,s,"chh","浮窗默认模型" if z else "Window default",
                    "model","省略后沿用命令行配置" if z else "Omit this field to use\nthe terminal default.")
            window(c,s,"app.json",[(.26,"model",selection(DEMO)),(.617,"model","")])
        else:
            section(c,s,"ch","命令行默认模型" if z else "Terminal default",
                    "agent.model","渠道 ID / 模型 ID" if z else "Provider ID / Model ID")
            window(c,s,"config.json",[(.325,"agent",""),(.458,"model",""),(.624,"model",selection(DEMO))])
    elif op=="check":
        command(c,s,"核对模型全名" if z else "Check the full model name",
                [("ch models",selection(DEMO))],
                "查看 models 字段，不发起模型请求" if z else
                "Read the models field. This makes no inference request.")
    elif op=="reload":
        reload(c,s)
    else:
        raise KeyError(op)
