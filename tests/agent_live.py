"""Opt-in live main-agent tests using only a disposable application and workspace.

Set CYBERHAND_TEST_KEY and use the model's base_url for CYBERHAND_TEST_URL.
Omit /v1 for Anthropic Messages. Desktop tests use an isolated X server
or a verified native Windows test window.
The separate voice test generates its own audio without a microphone.
"""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time


def speak(path, text, voice="Microsoft Huihui Desktop"):
    # Only the local synthesizer sees the source sentence. Keep media
    # outside the agent workspace and the digits out of file names.
    powershell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    subprocess.run([powershell, "-NoProfile", "-NonInteractive", "-Command", """
        $ErrorActionPreference = 'Stop'
        Add-Type -AssemblyName System.Speech
        $s = [System.Speech.Synthesis.SpeechSynthesizer]::new()
        try {
            $s.SelectVoice($env:WAVE_VOICE)
            $s.Rate = 1
            $s.SetOutputToWaveFile($env:WAVE_PATH)
            $s.Speak($env:WAVE_TEXT)
        } finally { $s.Dispose() }
    """], env=dict(os.environ, WAVE_PATH=str(path), WAVE_TEXT=text, WAVE_VOICE=voice),
                   check=True, timeout=30)
    return path


def spoken(digits):
    return "，".join("零一二三四五六七八九"[int(d)] for d in digits)


def voice_env(api, home):
    model = "mimo-v2.6-flash"
    provider = dict(api=api, base_url=os.environ["CYBERHAND_TEST_URL"],
                    api_key_env="CYBERHAND_TEST_KEY", models=[dict(id=model, input=["text", "audio"])])
    (home / "models.json").write_text(json.dumps({"providers": {"live": provider}}))
    # The disposable workspace is the only file-tool grant for live fixtures.
    (home / "config.json").write_text(json.dumps({
        "agent": {"model": "live/" + model, "shell": False, "file_access": "workspace"}}))
    env = dict(os.environ, CYBERHAND_HOME=str(home), HOME=str(home), USERPROFILE=str(home), PATH="")
    env.pop("CYBERHAND_SESSION", None)
    return env


def voice(binary, api, home, workspace):
    env = voice_env(api, home)

    def run(cwd, sound, mode):
        encoded = base64.b64encode(sound.read_bytes()).decode("ascii")
        data = None
        if mode == "json":
            args = ["--json"]
            data = json.dumps(dict(voice=True, content=[dict(type="audio", mime="audio/wav", data=encoded)])).encode()
        elif mode == "voice":
            args = ["--voice", sound]
        else:
            args = ["--continue", "@" + str(sound), "录音中提到的六位编号是什么？请仅回复六位阿拉伯数字。"]
        proc = subprocess.run([binary, "agent", *args], cwd=cwd, env=env, input=data,
                              stdout=subprocess.PIPE, timeout=240, creationflags=subprocess.CREATE_NO_WINDOW)
        result = json.loads(proc.stdout)
        print(mode, json.dumps(result), flush=True)
        assert proc.returncode == 0, result
        journal = home / "agent" / "sessions" / (result["session"] + ".jsonl")
        raw = journal.read_text(encoding="utf-8")
        assert sound.name not in raw
        events = [json.loads(line) for line in raw.splitlines()[1:]]
        current = events[max(i for i, event in enumerate(events) if event["role"] == "user"):]
        assert current[0]["details"]["voice"] == (mode != "attachment")
        if mode == "attachment":
            assert encoded not in raw
        else:
            assert current[0]["base64"] == encoded and raw.count(encoded) == 1
            assert current[0]["details"]["speech"] == dict(
                mime="audio/wav", bytes=sound.stat().st_size,
                sha256=hashlib.sha256(sound.read_bytes()).hexdigest())
        tools = [t["tool"] for e in current if e["role"] == "tools" for t in json.loads(e["text"]) if t["ok"]]
        print("Tools:", tools, flush=True)
        return result, tools

    def instruction(mode, number):
        cwd = workspace / mode
        cwd.mkdir()
        sound = speak(home / (mode + ".wav"), "请在当前目录新建一个文件，文件名是中文的回执两个字，不加扩展名。"
                      f"文件内容只写这六位阿拉伯数字，{spoken(number)}。请读回文件核对，然后在回复中告诉我这六位数字。")
        result, tools = run(cwd, sound, mode)
        assert result["status"] == "done" and number in result["message"], number
        assert "write" in tools and "read" in tools[tools.index("write") + 1:], tools
        receipt = Path(result["workspace"]) / "回执"
        assert receipt.read_text(encoding="utf-8").strip() == number, number
        return result["session"], receipt

    # Different numbers prevent a previous answer from passing the next
    # listening test. Check both the tool receipts and the actual file.
    first, second, reference = map(str, secrets.SystemRandom().sample(range(100000, 1000000), 3))
    original, _ = instruction("voice", first)
    session, receipt = instruction("json", second)
    assert session != original
    clip = speak(home / "clip.wav", f"本次测试的编号是，{spoken(reference)}。")
    answer, _ = run(workspace / "json", clip, "attachment")
    assert answer["session"] == session and answer["status"] == "done"
    assert reference in answer["message"], reference
    assert receipt.read_text(encoding="utf-8").strip() == second


def exercise(binary, api, pump, home, workspace, target, check):
    deployment = json.loads(Path(__file__).with_name("live-model.json").read_text())
    profile = "live/" + deployment["id"]
    if sys.platform == "win32":
        deployment["input"] = ["text"]
    provider = dict(api=api, base_url=os.environ["CYBERHAND_TEST_URL"],
                    api_key_env="CYBERHAND_TEST_KEY", models=[deployment])
    (home / "models.json").write_text(json.dumps({"providers": {"live": provider}}))
    (home / "config.json").write_text(json.dumps({
        "agent": {"model": profile, "shell": False, "file_access": "workspace"},
        "exec": {"model": profile, "vision": "single"},
    }))
    env = dict(os.environ, CYBERHAND_HOME=str(home), HOME=str(home), USERPROFILE=str(home), PATH="")
    env.pop("CYBERHAND_SESSION", None)
    started = time.monotonic()
    with ThreadPoolExecutor(max_workers=1) as pool:
        job = pool.submit(subprocess.run, [binary, "agent", target], env=env, cwd=workspace,
                          stdout=subprocess.PIPE, timeout=240,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        while not job.done():
            pump()
            time.sleep(.01)
        proc = job.result()
    pump()
    result = json.loads(proc.stdout)
    print(json.dumps(dict(seconds=round(time.monotonic() - started, 2), **result)), flush=True)
    assert proc.returncode == 0 and result["status"] == "done", result
    check(result)
    parent = home / "agent" / "sessions" / (result["session"] + ".jsonl")
    log = [json.loads(line) for line in parent.read_text(encoding="utf-8").splitlines()[1:]]
    tools = [tool for event in log if event["role"] == "tools" for tool in json.loads(event["text"])]
    names = [tool["tool"] for tool in tools if tool["ok"]]
    assert "computer_exec" in names and "computer_use" in names[names.index("computer_exec") + 1:], tools
    assert log[-1]["role"] == "done"
    desktop = home / "sessions" / (result["desktop_session"] + ".jsonl")
    events = [json.loads(line)["role"] for line in desktop.read_text(encoding="utf-8").splitlines()[1:]]
    assert "user" in events and "direct" in events[events.index("user") + 1:], events
    print("Main model and execution model shared one desktop session:", names, flush=True)


def windows(binary, api, home, workspace):
    import accessibility as gui
    gui.binary = str(binary)
    gui.u.ShowWindow(gui.ptr(gui.window), 4)  # SW_SHOWNOACTIVATE
    try:
        gui.settle()
        env = dict(os.environ, CYBERHAND_HOME=str(home), PATH="")
        env.pop("CYBERHAND_SESSION", None)
        windows = gui.caller(env)("--app", gui.title, "--no-cursor", "list-windows")
        target, = windows["data"]["windows"]
        wid = target["id"]
        assert target["title"] == gui.title
        assert wid.startswith(f"w-{os.getpid():x}-") and wid.endswith(f"-{gui.window:x}")
        code = str(100000 + secrets.randbelow(900000))
        task = (f"Use accessibility only and set window_id={wid} on EVERY call. No other window, "
                "coordinate input, screenshots or unrelated tools. First call computer_exec with "
                f"input=accessibility and task to check Blue task and replace the editable field with {code}, "
                "leaving Green task unchecked. Then separately use computer_use observe=snapshot on the "
                "same window to verify both controls yourself. Report the actual field value in your handoff.")

        def check(result):
            assert gui.checked() == [True, False] and gui.field_value() == code, gui.checked()
            assert code in result["message"]

        exercise(binary, api, gui.pump, home, workspace, task, check)
    finally:
        gui.u.DestroyWindow(gui.ptr(gui.window))


def linux(binary, api, home, workspace):
    import tkinter as tk
    assert "xvfb-run." in os.environ.get("XAUTHORITY", "")
    window = tk.Tk()
    window.overrideredirect(True)
    window.geometry("960x640+0+0")
    window.configure(bg="white")
    clicks = []
    code = str(100000 + secrets.randbelow(900000))
    status = tk.Label(window, text="Awaiting approval", font=("DejaVu Sans", 32), bg="white")
    status.place(x=50, y=80)

    def approve():
        clicks.append(True)
        status.configure(text="Receipt " + code)

    tk.Button(window, text="Approve test order", font=("DejaVu Sans", 24), command=approve).place(
        x=250, y=260, width=460, height=110)
    window.update()

    def check(result):
        assert clicks == [True] and code in result["message"], clicks

    try:
        exercise(binary, api, window.update, home, workspace,
                 "On this isolated test desktop first use computer_exec with input=coordinate to click "
                 "Approve test order exactly once and wait for a receipt. Then use computer_use with "
                 "observe=screenshot to verify the receipt yourself. Do not click again. Report the six "
                 "digits in your handoff. No other tools or applications.", check)
    finally:
        window.destroy()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--live", action="store_true", required=True)
    parser.add_argument("--api", choices=["openai-completions", "openai-responses", "anthropic-messages"], default="openai-completions")
    parser.add_argument("--voice", action="store_true", help="Test MiMo audio with the Windows Chinese desktop voice")
    args = parser.parse_args()
    if not __debug__ or not all(os.environ.get(k) for k in ("CYBERHAND_TEST_URL", "CYBERHAND_TEST_KEY")):
        raise SystemExit("Enable assertions and set CYBERHAND_TEST_URL and CYBERHAND_TEST_KEY")
    if sys.platform not in ("linux", "win32"):
        raise SystemExit("No isolated fixture for this platform")
    if args.voice and (sys.platform != "win32" or args.api != "openai-completions"):
        parser.error("--voice requires Windows and --api openai-completions")
    if sys.platform == "linux" and "CYBERHAND_LIVE_XVFB" not in os.environ:
        env = dict(os.environ, CYBERHAND_LIVE_XVFB="1")
        for key in ("DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY"):
            env.pop(key, None)
        sys.exit(subprocess.call(["xvfb-run", "-a", "-s", "-noreset -screen 0 960x640x24",
                                  sys.executable, *sys.argv], env=env))
    with tempfile.TemporaryDirectory() as profile_dir, tempfile.TemporaryDirectory() as cwd:
        # Windows resolves the desktop lease's cache under the test profile.
        if sys.platform == "win32":
            (Path(profile_dir) / "AppData/Local").mkdir(parents=True)
        test = windows if sys.platform == "win32" else linux
        if args.voice:
            test = voice
        test(args.binary.resolve(), args.api, Path(profile_dir), Path(cwd))
