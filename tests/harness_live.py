"""Exercise a real model, two workers, an image and two apps through Harness.

Opt in with --live and CYBERHAND_TEST_KEY. Set CYBERHAND_TEST_URL to the
model's base_url, omitting /v1 for Anthropic Messages.
Run inside a disposable Xvfb with GTK, AT-SPI, Tk, Pillow, a window manager
and a private session bus. The model can read the generated desktop,
the synthetic fixtures and IANA's public page.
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

from harness import Xvfb, environment, until

SOURCE = "https://www.iana.org/help/example-domains"


def journal(path):
    return [json.loads(row) for row in path.read_bytes().splitlines()[1:]]


def successful(events):
    return [item["tool"] for event in events if event["role"] == "tools"
            for item in json.loads(event["text"]) if item["ok"]]


def verify(root, session, result, sku, code, total, selected, observed, questions):
    report = root / "agent" / "workspaces" / session / "release.txt"
    events = journal(root / "agent" / "sessions" / f"{session}.jsonl")
    tools = successful(events)
    ids = [e["details"]["child"] for e in events if e["role"] == "child_start"]
    workers = [successful(journal(root / "agent" / "children" / "sessions" / f"{sid}.jsonl")) for sid in ids]
    print(json.dumps(dict(parent=tools, workers=workers, sources=result.get("sources"),
                          status=result["status"], observed=sorted(observed))), flush=True)
    assert result["status"] == "done" and events[-1]["role"] == "done", result
    assert questions == 1 and tools.count("show") >= 2
    assert "computer_use" in tools and "write" in tools and "shell" not in tools
    assert len(ids) == 2 and len([e for e in events if e["role"] == "child_result"]) == 2
    assert any("read" in workers[i] and "webfetch" in workers[1 - i] for i in (0, 1))
    assert all("shell" not in worker and "subagent" not in worker for worker in workers)
    assert str(report) in result["files"], result
    body = report.read_text(encoding="utf-8")
    for expected in (sku, code, str(total), selected, "6761", "2606", SOURCE):
        assert expected in body, (expected, body)


def run(args, root, gui):
    from PIL import Image, ImageDraw, ImageFont
    import tkinter as tk
    env = dict(environment(root), HOME=str(root), USERPROFILE=str(root))
    model = "deepseek-v4.1-flash"
    provider = dict(api=args.api, base_url=os.environ["CYBERHAND_TEST_URL"],
                    api_key_env="CYBERHAND_TEST_KEY",
                    models=[dict(id=model, input=["text", "image"])])
    (root / "models.json").write_text(json.dumps({"providers": {"live": provider}}))
    # Keep the external model's file tools inside the disposable fixture.
    (root / "config.json").write_text(json.dumps({
        "agent": {"model": "live/" + model, "shell": False,
                  "file_access": "workspace", "max_subagents": 2}}))
    # The SKU appears only in the attachment. The code appears only in
    # the second application. Neither enters the task description.
    sku, code = map(str, secrets.SystemRandom().sample(range(100000, 1000000), 2))
    picture = Image.new("RGB", (550, 130), "white")
    font = ImageFont.truetype("DejaVuSans-Bold.ttf", 58)
    ImageDraw.Draw(picture).text((30, 30), "SKU " + sku, font=font, fill="#182035")
    picture.save(root / "ticket.png")
    warehouse = tk.Tk()
    warehouse.overrideredirect(True)
    warehouse.geometry("600x180+670+55")
    tk.Label(warehouse, text="Warehouse code\n" + code, font=("DejaVu Sans", 36),
             fg="black", bg="white").pack(expand=True, fill="both")
    warehouse.update()
    gui.settle()
    selected = secrets.choice(["Blue", "Green"])
    values = secrets.SystemRandom().sample(range(10, 100), 3)
    total = sum(values)
    app = args.app.resolve(strict=True)

    def control(*command, starting=False):
        p = subprocess.run([app, *command], cwd=root, env=env, capture_output=True, timeout=15)
        data = json.loads(p.stdout)
        if starting and data.get("error") == "not_running":
            return None
        assert p.returncode == 0 and data["status"] == "ok", (command[0], data)
        return data

    def check():
        state = until(lambda: control("status", starting=True), "app did not start")
        assert state["pid"] == proc.pid and not state["active"] and not state["visible"]
        sid = control("new")["pinned_session"]
        folder = root / "agent" / "workspaces" / sid
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "inventory.csv").write_text("item,units\n" + "".join(
            f"{name},{value}\n" for name, value in zip("ABC", values)))
        prompt = (
            "Prepare a test release report. Start two subagents in parallel. Have one use read on "
            "inventory.csv in this workspace and report the units total. Have the other use webfetch "
            f"on {SOURCE} and report both RFC numbers listed with that URL. "
            "You personally read the SKU from my attached image and use computer_use screenshot to "
            "see the six-digit Warehouse code in the separate display. Use show to ask which task to "
            "select, with exactly two choices Blue and Green in that order. Wait for the answer. "
            f"Use computer_use accessibility only on the window titled '{gui.title}' to check just the "
            "chosen task and set its editable field to the six warehouse digits. Verify those controls. "
            "Collect both workers' reports. Write release.txt in the workspace with the SKU, warehouse "
            "code, chosen color in title case, inventory total, both RFC numbers and full source URL. "
            "Show the result including the file, then complete handoff with that file. "
            "Do not change anything else or interact with other windows."
        )
        started = time.monotonic()
        received = control("send", prompt, "--attach", "ticket.png")
        request = received["request_id"]
        assert received["pinned_session"] == sid
        seen = set()
        questions = 0
        while time.monotonic() - started < 240:
            tasks = control("tasks")
            seen.update(task["tool"] for task in tasks["tasks"])
            if tasks["waiting_for_reply"]:
                question = control("question")
                assert question["options"] == ["Blue", "Green"] and not questions, question
                control("answer", question["id"], "--choice", "1" if selected == "Blue" else "2")
                questions += 1
            if not tasks["active"]:
                reply = control("result", request)
                assert not reply["active"] and reply["request_id"] == request
                verify(root, sid, reply["result"], sku, code, total, selected, seen, questions)
                assert control("usage")["metrics"]["context_tokens"] > 0
                assert control("status")["show_visible"]
                print(json.dumps(dict(seconds=round(time.monotonic()-started, 2),
                                      choice=selected, total=total, code=code, sku=sku)))
                return reply["result"]
            time.sleep(.15)
        raise TimeoutError("live task did not finish")

    proc = subprocess.Popen([app, "--background"], env=env, cwd=root)
    try:
        with ThreadPoolExecutor(max_workers=1) as pool:
            job = pool.submit(check)
            while not job.done():
                gui.pump()
                warehouse.update()
                time.sleep(.005)
            result = job.result()
        gui.pump()
        assert gui.field_value() == code and gui.checked() == [selected == "Blue", selected == "Green"]
        assert SOURCE in result.get("sources", []), result.get("sources")
    finally:
        warehouse.destroy()
        # Only control the process from this test's private home. A failed
        # run can be stopped before returning that disposable session to idle.
        if proc.poll() is None:
            state = control("status")
            assert state["pid"] == proc.pid
            if state["active"]:
                control("force-stop")
                until(lambda: not control("status")["active"], "worker did not stop")
            if control("status")["task"] == "stopped":
                control("new")
            control("quit")
            assert proc.wait(timeout=10) == 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--live", required=True, action="store_true")
    parser.add_argument("--api", default="openai-completions", choices=["openai-completions", "openai-responses", "anthropic-messages"])
    args = parser.parse_args()
    if (not __debug__ or sys.platform != "linux" or not os.getenv("DBUS_SESSION_BUS_ADDRESS")
            or not all(os.getenv(k) for k in ("CYBERHAND_TEST_URL", "CYBERHAND_TEST_KEY"))
            or "xvfb-run." not in os.environ.get("XAUTHORITY", "")):
        parser.error("use a private Xvfb with D-Bus, assertions and the test endpoint")
    desk = Xvfb()
    import accessibility as gui
    with tempfile.TemporaryDirectory(prefix="cyberhand-live-") as tmp:
        run(args, Path(tmp), gui)
