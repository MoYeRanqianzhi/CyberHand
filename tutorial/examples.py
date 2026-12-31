"""Valid examples shared by the screen, handout and offline CLI checks.

The model ID, protocol and media rows come from the same data as the native
form. These examples never inspect the viewer's environment or credentials.
"""
import json
import re

from course import CATALOG

DEMO = "deepseek"
VARIABLE = "DEEPSEEK_API_KEY"
FOLDER = "~/.cyberhand/"
WIN_FOLDER = r"%USERPROFILE%\.cyberhand"
KEY_PLACEHOLDER = "YOUR_API_KEY"
CONFIG_DOC = "https://github.com/MoYeRanqianzhi/CyberHand/blob/main/docs/configuration.md"


def selection(key):
    return key + "/" + CATALOG[key]["model"]


def models(key, variable=None):
    """Base URL and key issuer must match. Never put a secret in this file."""
    route = CATALOG[key]
    model = {"id": route["model"], **{k: route[k] for k in ("input", "output", "tools")}}
    provider = {"api": route["api"], "base_url": route["base"]}
    if variable:
        if route["auth"] != "key":
            raise ValueError("Local Ollama requires no API credentials")
        provider["api_key_env"] = variable
    if "session_header" in route:
        provider["session_header"] = route["session_header"]
    provider["models"] = [model]
    return {"providers": {key: provider}}


def files(key=DEMO):
    """Omit the optional app.model to inherit the CLI's agent.model."""
    result = {"models.json": models(key)}
    if CATALOG[key]["auth"] == "key":
        result["auth.json"] = {key: {"api_key": KEY_PLACEHOLDER}}
    result["config.json"] = {"agent": {"model": selection(key)}}
    result["app.json"] = {"model": selection(key)}
    return result


def code(data):
    """Keep input/output arrays on one line to match the form layout."""
    pretty = json.dumps(data, ensure_ascii=False, indent=2)
    compact = re.sub(r'\[\s*(?:"[a-z]+"\s*,?\s*)+\]', lambda m: json.dumps(json.loads(m[0])), pretty)
    text = compact.replace('[\n        {', '[{').replace('        }\n      ]', '      }]')
    text = re.sub(r'^          "', '        "', text, flags=re.MULTILINE)
    if json.loads(text) != data:
        raise ValueError("Formatting changed an example")
    return text


def inputs(route, zh):
    names = {"text": ("文本", "Text"), "image": ("图片", "Image"),
             "audio": ("音频", "Audio"), "video": ("视频", "Video")}
    return ("、" if zh else ", ").join(names[m][0 if zh else 1] for m in route["input"])
