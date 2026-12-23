"""Opt-in, billable model tests restricted to synthetic application data.

Pass the CLI path first, then --live. Set CYBERHAND_TEST_KEY and use the
model's base_url for CYBERHAND_TEST_URL. Omit /v1 for Anthropic Messages.
A shared gateway can include /v1 when testing all three protocols.
Linux uses a dedicated Xvfb display. Windows uses only UI Automation
within a verified fixture window, without images.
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


def run_task(binary, env, pump, *args):
    start = time.monotonic()
    # Pump GUI messages while draining the CLI pipe independently. A full
    # pipe must not block the fixture from receiving a control operation.
    with ThreadPoolExecutor(max_workers=1) as pool:
        job = pool.submit(subprocess.run, [binary, "exec", *args], env=env,
                          stdout=subprocess.PIPE, timeout=240,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        while not job.done():
            pump()
            time.sleep(.01)
        proc = job.result()
    pump()
    result = json.loads(proc.stdout)
    print(json.dumps({"seconds": round(time.monotonic() - start, 2), **result}), flush=True)
    assert proc.returncode == 0 and result["status"] == "done", result
    return result


model = "deepseek-v4.1-flash"


def configure(home, api, vision):
    # Exercise the embedded catalog, including its token limits, session
    # header and default effort. Only the transport and key source change.
    provider = dict(api=api, base_url=os.environ["CYBERHAND_TEST_URL"],
                    api_key_env="CYBERHAND_TEST_KEY")
    if args.compact:
        # Make the trigger reproducible without spending a full production
        # context window. Keep all other model capabilities and settings.
        provider["models"] = [{"id": model, "context_window": 8192}]
    (home / "models.json").write_text(json.dumps({"providers": {"opencode-go": provider}}))
    (home / "config.json").write_text(json.dumps({"exec": {"model": "opencode-go/" + model,
                                                            "vision": vision}}))
    env = dict(os.environ, CYBERHAND_HOME=str(home), PATH="")
    env.pop("CYBERHAND_SESSION", None)
    return env


def prior_actions(binary, env):
    """Build real receipts in an isolated session without physical input."""
    if not args.compact:
        return []
    from resident import service, connection
    with service(binary, env), connection(binary, env) as send:
        select = []
        for _ in range(420):
            result = send("--no-cursor", *select, "wait", "0")
            assert result["status"] == "ok", result
            select = ["--session", result["session"]]
    return select


def check_compaction(home, result):
    if not args.compact:
        return
    path = home / "sessions" / (result["session"] + ".jsonl")
    events = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()[1:]]
    checkpoints = [e for e in events if e["role"] == "compaction"]
    assert len(checkpoints) == result["compactions"] >= 1
    assert sum(e["role"] == "direct" for e in events) == 420
    assert checkpoints[0]["details"]["reason"] == "threshold"
    assert checkpoints[0]["text"].strip()


def controls(binary, api, vision, effort, home):
    env = configure(home, api, vision)
    # Resolve the disposable Win32 window locally. Only the exact process
    # generation and handle may be passed to the model-driven operation.
    windows = fixture.caller(env)("--app", fixture.title, "--no-cursor", "list-windows")
    target, = windows["data"]["windows"]
    wid = target["id"]
    assert target["title"] == fixture.title
    assert wid.startswith(f"w-{os.getpid():x}-") and wid.endswith(f"-{fixture.window:x}")
    choose = not fixture.checked()[0]
    code = str(100000 + secrets.randbelow(900000))
    state = "checked" if choose else "unchecked"
    result = run_task(binary, env, fixture.pump, *prior_actions(binary, env), "--input", "accessibility",
                      "--window-id", wid, "--no-cursor", "--effort", effort,
                      f"Set Blue task to {state}. Leave Green task unchecked. "
                      f"Replace the entire editable field with {code}. "
                      "Verify both changes from the updated controls, then handoff.")
    assert result["api"] == api and result["model"] == model and result["effort"] == effort
    assert result["transport"] == "accessibility" and result["frames"] == 0
    assert fixture.checked() == [choose, False] and fixture.field_value() == code
    check_compaction(home, result)


def exercise(binary, api, vision, effort, home):
    receipt = str(100000 + secrets.randbelow(900000))
    clicked = []
    env = configure(home, api, vision)

    def verify():
        clicked.append(True)
        status.configure(text="Receipt " + receipt)

    status = tk.Label(window, text="Ready", bg="#ffffff", font=("DejaVu Sans", 36))
    status.place(relx=.5, rely=.23, anchor="center")
    button = tk.Button(window, text="Verify", command=verify, bg="#1157ba", fg="white",
                       font=("DejaVu Sans", 28), activebackground="#236bcc")
    button.place(relx=secrets.choice([.28, .53, .72]), rely=.60,
                 anchor="center", width=280, height=112)
    window.update()
    try:
        first = run_task(binary, env, window.update, *prior_actions(binary, env), "--effort", effort,
                         "Click the blue Verify button once. Read the new six-digit receipt "
                         "from the screen after the click. Use write to store just those digits "
                         "in receipt.txt. Confirm the write, then handoff with only the word Recorded. "
                         "Do not include the number in your report.")
        assert clicked == [True], clicked
        assert first["api"] == api and first["model"] == model and first["effort"] == effort
        assert first["frames"] >= 2 and first["actions"] >= 1
        path = home / "sessions" / (first["session"] + ".jsonl")
        log = path.read_text(encoding="utf-8")
        assert receipt not in log and any("receipt.txt" in e["text"] for e in
            map(json.loads, log.splitlines()[1:]) if e["role"] == "user")
        check_compaction(home, first)
        assert path.with_suffix(".sqlite").is_file()
        second = run_task(binary, env, window.update, "--continue", "--vision", "on-demand",
                          "Read receipt.txt using the read tool. Do not look at the desktop. "
                          "Use handoff to report only the six digits from that note.")
        assert second["session"] == first["session"] and second["message"].strip() == receipt
        assert second["effort"] == "low"
        assert second["actions"] == second["frames"] == 0 and clicked == [True]
    finally:
        status.destroy()
        button.destroy()


def run_cases(test):
    for entry in [("openai-completions", "single", "low"), ("openai-responses", "continuous", "high"),
                  ("anthropic-messages", "on-demand", "max")]:
        if args.api is None or args.api == entry[0]:
            with tempfile.TemporaryDirectory() as store:
                test(str(args.binary.resolve()), *entry, Path(store))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--live", action="store_true", required=True)
    parser.add_argument("--api", choices=["openai-completions", "openai-responses", "anthropic-messages"])
    parser.add_argument("--compact", action="store_true",
                        help="resume a long use session with an 8192-token context budget")
    args = parser.parse_args()
    if not __debug__ or not all(os.environ.get(k) for k in ("CYBERHAND_TEST_KEY", "CYBERHAND_TEST_URL")):
        raise SystemExit("Enable Python assertions and set CYBERHAND_TEST_KEY and CYBERHAND_TEST_URL")
    if sys.platform == "win32":
        import accessibility as fixture
        fixture.binary = str(args.binary.resolve())
        fixture.u.ShowWindow(fixture.ptr(fixture.window), 4)  # SW_SHOWNOACTIVATE
        try:
            fixture.settle()
            run_cases(controls)
        finally:
            fixture.u.DestroyWindow(fixture.ptr(fixture.window))
        sys.exit(0)
    if sys.platform != "linux":
        raise SystemExit("No isolated test desktop on this platform")
    import tkinter as tk
    # xvfb-run creates its own authority cookie. Do not let the private
    # subprocess fall back to any pre-existing desktop or Wayland service.
    if "CYBERHAND_LIVE_XVFB" not in os.environ:
        env = dict(os.environ, CYBERHAND_LIVE_XVFB="1")
        for key in ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY"]:
            env.pop(key, None)
        sys.exit(subprocess.call(["xvfb-run", "-a", "-s", "-noreset -screen 0 960x640x24",
                                  sys.executable, *sys.argv], env=env))
    if "xvfb-run." not in os.environ.get("XAUTHORITY", ""):
        raise SystemExit("Refusing to use an existing desktop")
    window = tk.Tk()
    window.overrideredirect(True)
    window.geometry("960x640+0+0")
    window.configure(bg="#ffffff")
    try:
        run_cases(exercise)
    finally:
        window.destroy()
