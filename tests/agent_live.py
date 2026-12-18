"""Opt-in live main-agent tests using only a disposable application and workspace.

Set CYBERHAND_TEST_URL (including /v1) and CYBERHAND_TEST_KEY. The Linux
fixture owns an isolated X server. On Windows both models use text-only
profiles and the only requested target is a verified native test window.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time


def exercise(binary, api, pump, home, workspace, target, check):
    model = "deepseek-v4.1-flash"
    profile = "opencode-go/" + model
    provider = dict(api=api, base_url=os.environ["CYBERHAND_TEST_URL"],
                    api_key_env="CYBERHAND_TEST_KEY")
    if sys.platform == "win32":
        provider["models"] = [{"id": model, "input": ["text"]}]
    (home / "models.json").write_text(json.dumps({"providers": {"opencode-go": provider}}))
    (home / "config.json").write_text(json.dumps({
        "agent": {"model": profile, "shell": False},
        "exec": {"model": profile, "vision": "single"},
    }))
    env = dict(os.environ, CYBERHAND_HOME=str(home), PATH="")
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
    parser.add_argument("--api", choices=["chat", "openai", "anthropic"], default="chat")
    args = parser.parse_args()
    if not __debug__ or not all(os.environ.get(k) for k in ("CYBERHAND_TEST_URL", "CYBERHAND_TEST_KEY")):
        raise SystemExit("Enable assertions and set CYBERHAND_TEST_URL and CYBERHAND_TEST_KEY")
    if sys.platform not in ("linux", "win32"):
        raise SystemExit("No isolated fixture for this platform")
    if sys.platform == "linux" and "CYBERHAND_LIVE_XVFB" not in os.environ:
        env = dict(os.environ, CYBERHAND_LIVE_XVFB="1")
        for key in ("DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY"):
            env.pop(key, None)
        sys.exit(subprocess.call(["xvfb-run", "-a", "-s", "-noreset -screen 0 960x640x24",
                                  sys.executable, *sys.argv], env=env))
    with tempfile.TemporaryDirectory() as profile_dir, tempfile.TemporaryDirectory() as cwd:
        test = windows if sys.platform == "win32" else linux
        test(args.binary.resolve(), args.api, Path(profile_dir), Path(cwd))
