"""Run the standalone CLI against a local origin and a disposable browser.

Supply the executable as argv[1] and CH_TEST_BROWSER as the browser path.
No other profile, service, network origin or model endpoint is needed.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Page(BaseHTTPRequestHandler):
    visits = []

    def do_GET(self):
        Page.visits.append(self.path)
        data = b"""<!doctype html><title>Local only</title>
            <script>window.first=[innerWidth,localStorage.getItem('token')]</script>
            <input aria-label="Message"><button>Submit</button>"""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def check(folder, binary, server):
    root = Path(folder)
    executable = root / binary.name
    shutil.copy2(binary, executable)
    origin = "http://127.0.0.1:" + str(server.server_port)
    config = {
        "browser": {
            "browserName": "chromium",
            "launchOptions": {"executablePath": os.environ["CH_TEST_BROWSER"]},
            "contextOptions": {
                "viewport": {"width": 877, "height": 533},
                "baseURL": origin,
            },
        }
    }
    (root / "browser.json").write_text(json.dumps(config), encoding="utf-8")

    def start(*args, owner="alpha", entry="browser"):
        env = dict(os.environ, CYBERHAND_HOME=str(root / "home"),
                   CYBERHAND_BROWSER_CONTROLLER=owner, PATH="")
        return subprocess.Popen([executable, entry, *args], env=env, cwd=root,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def cli(*args, fail=False, **kw):
        process = start(*args, **kw)
        stdout, stderr = process.communicate(timeout=45)
        assert not stderr, (args, stderr)
        assert stdout, (args, process.returncode)
        row = json.loads(stdout)
        assert (row["status"] == "error") == fail == (process.returncode != 0), (args, row)
        return row

    try:
        open_args = ["open", "/first", "--config=browser.json"]
        a = cli(*open_args)
        assert cli("eval", "window.first")["result"] == [877, None]
        # The embedded interpreter speaks only to the Rust host. Keep a
        # live page handle across a selection change in a second context.
        result = cli("run-code", """async page=>{
            const message=page.getByRole("textbox",{name:/message/i})
            await message.fill("before")
            await expect(message).toHaveValue("before")
            const ctx=await browser.newContext({viewport:{width:712,height:500}})
            const second=await ctx.newPage("/second")
            await second.getByLabel("Message").fill("different")
            const values=[await message.inputValue(),await second.locator("input").inputValue(),
                          await second.evaluate((arg)=>innerWidth+arg,1),page.url()]
            await ctx.close()
            await page.bringToFront()
            return values
        }""")
        assert result["result"] == ["before", "different", 713, origin+"/first"], result
        simple = cli("""await expect(page).toHaveTitle("Local only")
            const buttons = await page.getByRole("button").allTextContents()
            return [buttons, await page.evaluate(()=>window.first[0])]""", entry="run")
        assert simple["result"] == [["Submit"], 877], simple
        cli('return await tools.browser({action:"upload",files:["unapproved"]})', entry="run", fail=True)
        cli('return await tools.browser({action:"open",session:"forbidden",executable:"x"})', entry="run", fail=True)
        cli("run-code", """async page=>{
            await page.evaluate(()=>{window.up=false;window.addEventListener("keyup",()=>window.up=true)})
            await page.keyboard.down("Shift")
            throw new Error("interrupt")
        }""", fail=True)
        assert cli("wait-for-function", "()=>window.up", "--timeout=1500")["result"]
        cli("localstorage-set", "token", "alpha")
        cli("cookie-set", "id", "alpha")
        b = cli(*open_args, owner="beta")
        assert a["browserId"] != b["browserId"] and a["controller"] != b["controller"]
        assert len(cli("list")["sessions"]) == 1
        assert len(cli("list", "--all")["sessions"]) == 2
        assert cli("cookie-list", owner="beta")["result"] == []
        assert cli("localstorage-get", "token", owner="beta")["result"] is None
        cli("eval", "1", "--browser-id=" + a["browserId"], owner="beta", fail=True)
        cli("title", "--tab=" + a["tab"], owner="beta", fail=True)
        cli("tab-new", "/sibling")
        assert cli("eval", "window.first")["result"] == [877, "alpha"]
        cli("tab-new", "/isolated", "--isolated-context=second")
        assert cli("eval", "window.first")["result"] == [877, None]
        cli("localstorage-set", "token", "second")
        cli("tab-new", "/again", "--isolated-context=second")
        assert cli("eval", "window.first")["result"] == [877, "second"]
        cli("context-close", "second")
        cli("tab-select", a["tab"])
        cli("sessionstorage-set", "session", "isolated")
        cli("eval", """new Promise((ok,no)=>{
            const open=indexedDB.open('fixture',1)
            open.onupgradeneeded=()=>open.result.createObjectStore('cache').put('stored','k')
            open.onsuccess=()=>{open.result.close();ok(true)}
            open.onerror=()=>no(open.error)
        })""")
        cli("state-save", "sample.json", "--indexed-db", "--session-storage")
        cli("state-save", "sample.json", fail=True)
        wait = start("wait-for-timeout", "1500")
        time.sleep(.25)
        assert cli("title", owner="beta")["result"] == "Local only"
        assert wait.poll() is None
        output, _ = wait.communicate(timeout=5)
        assert json.loads(output)["status"] == "ok"
        cli("close-all", owner="beta")
        assert len(cli("list")["sessions"]) == 1
        cli("close")
        cli(*open_args, "--profile=shared")
        cli("localstorage-set", "token", "retained")
        cli(*open_args, "--profile=shared", owner="beta", fail=True)
        cli("close")
        cli(*open_args, "--profile=shared")
        assert cli("eval", "window.first")["result"] == [877, "retained"]
        cli("close")
        requests = len(Page.visits)
        cli(*open_args, "--storage-state=sample.json")
        assert "/" not in Page.visits[requests:]
        assert cli("eval", "window.first")["result"] == [877, "alpha"]
        assert cli("sessionstorage-get", "session")["result"] == "isolated"
        assert cli("eval", """new Promise((ok,no)=>{
            const open=indexedDB.open('fixture')
            open.onsuccess=()=>{
                const get=open.result.transaction('cache').objectStore('cache').get('k')
                get.onsuccess=()=>{open.result.close();ok(get.result)}
                get.onerror=()=>no(get.error)
            }
            open.onerror=()=>no(open.error)
        })""")["result"] == "stored"
        cli("localstorage-clear")
        cli("tab-new", "/logged-out")
        assert cli("eval", "window.first")["result"] == [877, None]
        cli("close")
        print("Controller, browser, context, profile and state checks passed.")
    finally:
        for owner in ["alpha", "beta"]:
            cli("close-all", owner=owner)
        # The Windows loader holds the private copy while the idle service
        # drains. Wait for its own exit instead of terminating the process.
        time.sleep(5)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory() as folder:
                check(folder, Path(sys.argv[1]).resolve(), server)
        finally:
            server.shutdown()
