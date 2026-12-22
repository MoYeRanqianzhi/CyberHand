"""Check image delivery through installed agent CLIs with local model fixtures.

Run on an isolated X11 desktop with only the loopback interface up. No provider
credentials are needed. Give absolute client executable paths. These clients
own their own test sessions. Only the fixture reads their model requests.
"""
import argparse
import base64
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import threading
import time
import uuid

from PIL import Image


def verify(encoded):
    data = base64.b64decode(encoded, validate=True)
    img = Image.open(io.BytesIO(data))
    assert img.size == (64, 48), img.size
    img.load()


def blocks(value):
    if isinstance(value, dict):
        yield value
        for v in value.values():
            yield from blocks(v)
    elif isinstance(value, list):
        for v in value:
            yield from blocks(v)


def images(body):
    for block in blocks(body):
        if block.get("type") in ("input_image", "image_url"):
            url = block.get("image_url")
            if isinstance(url, dict):
                url = url.get("url")
            if isinstance(url, str) and url.startswith("data:image/"):
                yield url.split(",", 1)[1]
        elif block.get("type") == "image" and "source" in block:
            yield block["source"]["data"]
        elif "inlineData" in block:
            yield block["inlineData"]["data"]


def tool_name(data):
    for t in data.get("tools", []):
        name = t.get("name", t.get("function", {}).get("name", ""))
        if name.endswith("screenshot") and ("cyberhand" in name or name == "screenshot"):
            return dict(name=name)
        for child in t.get("tools", []):
            if child.get("name") == "screenshot" and "cyberhand" in name:
                return dict(namespace=name, name="screenshot")
        for child in t.get("functionDeclarations", []):
            if child["name"].endswith("screenshot") and ("cyberhand" in child["name"] or child["name"] == "screenshot"):
                return dict(name=child["name"])
    return None


def responses(model, tool, args, n):
    identity = f"resp_{n}"
    basic = dict(id=identity, object="response", model=model, created_at=int(time.time()))
    yield dict(type="response.created", response=dict(basic, status="in_progress", output=[]))
    if tool:
        item = dict(tool, type="function_call", id=f"fc_{n}", call_id=f"call_{n}",
                    arguments=json.dumps(args), status="completed")
        yield dict(type="response.output_item.added", output_index=0, item=dict(item, arguments=""))
        yield dict(type="response.function_call_arguments.delta", output_index=0,
                   item_id=item["id"], delta=item["arguments"])
        yield dict(type="response.function_call_arguments.done", output_index=0,
                   item_id=item["id"], arguments=item["arguments"])
    else:
        item = dict(type="message", id=f"msg_{n}", role="assistant", status="completed",
                    content=[dict(type="output_text", text="image-ok", annotations=[])])
        yield dict(type="response.output_item.added", output_index=0, item=dict(item, content=[]))
        yield dict(type="response.content_part.added", output_index=0, content_index=0,
                   item_id=item["id"], part=dict(item["content"][0], text=""))
        yield dict(type="response.output_text.delta", output_index=0, content_index=0,
                   item_id=item["id"], delta="image-ok")
        yield dict(type="response.content_part.done", output_index=0, content_index=0,
                   item_id=item["id"], part=item["content"][0])
    yield dict(type="response.output_item.done", output_index=0, item=item)
    usage = dict(input_tokens=200, output_tokens=40, total_tokens=240,
                 input_tokens_details={"cached_tokens":0}, output_tokens_details={"reasoning_tokens":0})
    yield dict(type="response.completed", response=dict(basic, status="completed", output=[item], usage=usage))


def chat(model, tool, args, n):
    base = dict(id=f"chatcmpl-{n}", object="chat.completion.chunk",
                created=int(time.time()), model=model)
    delta = dict(role="assistant")
    if tool:
        delta["tool_calls"] = [dict(index=0, id=f"call_{n}", type="function",
                                   function=dict(name=tool["name"], arguments=json.dumps(args)))]
    else:
        delta["content"] = "image-ok"
    yield dict(base, choices=[dict(index=0, delta=delta, finish_reason=None)])
    yield dict(base, choices=[dict(index=0, delta={}, finish_reason="tool_calls" if tool else "stop")],
               usage=dict(prompt_tokens=200, completion_tokens=40, total_tokens=240))


def anthropic(model, tool, args, n):
    msg = dict(id=f"msg_{n}", type="message", model=model, role="assistant", content=[],
               stop_reason=None, stop_sequence=None, usage={"input_tokens":200,"output_tokens":0})
    yield dict(type="message_start", message=msg)
    if tool:
        block = dict(type="tool_use", id=f"toolu_{n}", name=tool["name"], input={})
        delta = dict(type="input_json_delta", partial_json=json.dumps(args))
    else:
        block = dict(type="text", text="")
        delta = dict(type="text_delta", text="image-ok")
    yield dict(type="content_block_start", index=0, content_block=block)
    yield dict(type="content_block_delta", index=0, delta=delta)
    yield dict(type="content_block_stop", index=0)
    yield dict(type="message_delta", delta={"stop_reason":"tool_use" if tool else "end_turn",
               "stop_sequence":None}, usage={"output_tokens":40})
    yield dict(type="message_stop")


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def finish_bytes(self, data, mime="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.finish_bytes(b'{"object":"list","data":[]}')

    def do_POST(self):
        payload = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if "count_tokens" in self.path:
            self.finish_bytes(b'{"input_tokens":200}')
            return
        if not any(path in self.path for path in ("/responses", "/messages", "/chat/completions",
                                                   ":streamGenerateContent", ":generateContent")):
            self.send_error(404)
            return
        try:
            body = json.loads(payload)
            tool = tool_name(body)
            frames = list(images(body))
            for frame in frames:
                verify(frame)
            names = [tool.get("name", tool.get("function", {}).get("name", ""))
                     for tool in body.get("tools", [])]
            if self.server.verbose:
                print("model path", self.path.split("?")[0], "tools", names, "frames", len(frames), flush=True)
            # Only the first provider request of a run is offered a tool.
            # A second provider request must contain the image. No other
            # action, model permission or user turn is generated here.
            if names or frames:
                self.server.events.append((tool, len(frames)))
            n = self.server.offset + len(self.server.events)
            invoke = tool if len(self.server.events) == 1 and names else None
            args = dict(region=[4, 3, 64, 48])
            if self.server.session and self.server.name == "codex":
                # The stateless client reports the active thread on each
                # call. This second server process has no private session cache.
                args["resume"] = True
            elif self.server.session:
                args["session"] = self.server.session
            params = (body.get("model","fixture"), invoke, args, n)
            if "GenerateContent" in self.path or ":generateContent" in self.path:
                part = {"functionCall":{"name":invoke["name"],"args":args}} if invoke else {"text":"image-ok"}
                answer = {"candidates":[{"content":{"parts":[part],"role":"model"},"finishReason":"STOP","index":0}],
                          "usageMetadata":{"promptTokenCount":200,"candidatesTokenCount":40,"totalTokenCount":240},
                          "modelVersion":"gemini-2.5-flash", "responseId":f"resp{n}"}
                if ":streamGenerateContent" in self.path:
                    self.finish_bytes(("data: " + json.dumps(answer) + "\n\n").encode(), "text/event-stream")
                else:
                    self.finish_bytes(json.dumps(answer).encode())
                return
            if "/responses" in self.path:
                parts = responses(*params)
            elif "/messages" in self.path:
                parts = anthropic(*params)
            else:
                parts = chat(*params)
            chunks = []
            for obj in parts:
                if "type" in obj:
                    chunks.append("event: " + obj["type"] + "\n")
                chunks.append("data: " + json.dumps(obj) + "\n\n")
            if "/chat/completions" in self.path:
                chunks.append("data: [DONE]\n\n")
            self.finish_bytes("".join(chunks).encode(), "text/event-stream")
        except Exception as err:
            self.server.failure = type(err).__name__
            self.send_error(400)


@contextmanager
def model(verbose):
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        server.verbose, server.offset, server.session, server.failure = verbose, 0, None, None
        server.events = []
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield server, f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            worker.join()


def isolated(root):
    # Whitelist process settings. Even the clients' default data directories
    # live under a fresh home. Ambient model keys and agent IDs never enter.
    env = {k:os.environ[k] for k in ("PATH","DISPLAY","XAUTHORITY","LANG","LC_ALL","FONTCONFIG_FILE",
                                     "FONTCONFIG_PATH","XDG_DATA_DIRS") if k in os.environ}
    env.update(HOME=str(root), CYBERHAND_HOME=str(root / "cyberhand"), TERM="dumb", NO_COLOR="1",
               XDG_CACHE_HOME=str(root / "cache"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"))
    return env

def configure(name, exe, binary, env, root, work, base):
    server = {"command":str(binary), "args":["mcp","--no-cursor"],
              "env":{k:env[k] for k in ("CYBERHAND_HOME","DISPLAY","XAUTHORITY") if k in env}}
    sid = str(uuid.uuid4())
    if name == "pi":
        profile = root / "pi"
        env.update(PI_CODING_AGENT_DIR=str(profile), PI_OFFLINE="1")
        profile.mkdir()
        (profile / "mcp.json").write_text(json.dumps({"mcpServers":{
            "cyberhand":dict(server, exposure="direct")}}))
        (profile / "models.json").write_text(json.dumps({"providers":{"fixture":{
            "api":"openai-completions","baseUrl":base+"/v1","apiKey":"fixture",
            "models":[{"id":"test","input":["text","image"],"contextWindow":131072,"maxTokens":2048}]
        }}}))
        prefix = [exe, "--offline", "--no-skills", "--no-context-files",
                  "--no-prompt-templates", "--no-themes", "--no-approve",
                  "--session-id", sid, "--model", "fixture/test", "--mode", "json"]
        return lambda _: prefix
    if name == "codex":
        profile = root / "codex"
        env.update(CODEX_HOME=str(profile))
        profile.mkdir()
        (profile / "config.toml").write_text(f"""
model = "gpt-5.4"
model_provider = "fixture"
approval_policy = "never"
sandbox_mode = "read-only"
check_for_update_on_startup = false
[analytics]
enabled = false
[model_providers.fixture]
name = "fixture"
base_url = "{base}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
[projects."{work}"]
trust_level = "trusted"
[mcp_servers.cyberhand]
command = "{binary}"
args = ["mcp", "--no-cursor"]
env = {{ CYBERHAND_HOME = "{env['CYBERHAND_HOME']}" }}
env_vars = ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_SESSION_TYPE"]
enabled = true
required = true
""")
        prefix = [exe, "exec", "--skip-git-repo-check", "--json"]
        return lambda previous: prefix + (["resume", previous] if previous else [])
    if name == "claude":
        env.update(ANTHROPIC_BASE_URL=base, ANTHROPIC_API_KEY="fixture", CLAUDE_CONFIG_DIR=str(root / "claude"),
                   CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", DISABLE_AUTOUPDATER="1",
                   CLAUDE_CODE_ENABLE_TELEMETRY="0", DISABLE_TELEMETRY="1", DISABLE_ERROR_REPORTING="1",
                   ENABLE_TOOL_SEARCH="false")
        mcp = json.dumps({"mcpServers":{"cyberhand":server}})
        prefix = [exe, "-p", "--model", "claude-sonnet-4-6", "--strict-mcp-config", "--mcp-config", mcp,
                  "--output-format", "json", "--allowedTools", "mcp__cyberhand__screenshot",
                  "--tools", "", "--max-turns", "3"]
        return lambda previous: prefix + (["--resume", previous] if previous else ["--session-id", sid])
    if name == "opencode":
        env.update(OPENCODE_DISABLE_AUTOUPDATE="true", OPENCODE_DISABLE_MODELS_FETCH="true",
                   OPENCODE_DISABLE_DEFAULT_PLUGINS="true", OPENCODE_DISABLE_LSP_DOWNLOAD="true")
        config = {"enabled_providers":["fixture"], "model":"fixture/vision",
                  "small_model":"fixture/vision", "provider":{"fixture":{
                      "npm":"@ai-sdk/openai-compatible", "name":"fixture",
                      "options":{"baseURL":base+"/v1", "apiKey":"fixture"},
                      "models":{"vision":{"name":"Vision","attachment":True,"tool_call":True,
                                "modalities":{"input":["text","image"],"output":["text"]},
                                "limit":{"context":131072,"output":2048}}}
                  }}, "mcp":{"cyberhand":{"type":"local", "command":[str(binary),"mcp","--no-cursor"],
                         "environment":server["env"], "enabled":True}}}
        env["OPENCODE_CONFIG_CONTENT"] = json.dumps(config)
        prefix = [exe, "run", "--format", "json", "--model", "fixture/vision", "--title", "fixture"]
        return lambda previous: prefix + (["--session", previous] if previous else [])
    if name == "gemini":
        # This process has a new, empty, fixture-owned project directory.
        env.update(GOOGLE_GEMINI_BASE_URL=base, GEMINI_API_KEY="fixture", GEMINI_CLI_NO_RELAUNCH="true",
                   GEMINI_CLI_TRUST_WORKSPACE="true")
        conf = root / ".gemini"
        conf.mkdir()
        config = {"general":{"enableAutoUpdate":False,"enableAutoUpdateNotification":False},
                  "security":{"auth":{"selectedType":"gemini-api-key"}},
                  "telemetry":{"enabled":False}, "mcpServers":{"cyberhand":dict(
                      server, includeTools=["screenshot"], trust=True)}}
        (conf / "settings.json").write_text(json.dumps(config))
        prefix = [exe, "--model", "gemini-2.5-flash", "--output-format","json"]
        return lambda previous: prefix + (["--resume", "latest"] if previous else ["--session-id", sid]) + ["-p"]
    if name == "dsh":
        env.update(DSH_HOME=str(root / "dsh"), DEEPSEEK_API_KEY="fixture", DEEPSEEK_BASE_URL=base+"/v1")
        patch = root / "fixture.cordis.yml"
        patch.write_text(json.dumps([{"insert":[{"id":"capture","name":"@deepseek-ai/dsh-mcp-client",
            "config":dict(server, serverName="cyberhand", transport="stdio", failOnStartupError=True)}]}]))
        prefix = [exe,"--profile","headless","--patch",str(patch),"--json"]
        return lambda previous: prefix + (["--session-id",previous] if previous else [])
    raise ValueError(name)


def run(name, exe, binary, verbose):
    with tempfile.TemporaryDirectory(dir=Path.home()) as tmp, model(verbose) as (fixture, url):
        root = Path(tmp)
        work = root / "work"
        work.mkdir()
        env = isolated(root)
        fixture.name = name
        command = configure(name, exe, binary, env, root, work, url)
        previous = task = None
        for run in range(2):
            fixture.events = []
            fixture.session = task
            fixture.offset = 10 * run
            args = [*command(previous), "Inspect the test region." if not run else "Check it again."]
            result = subprocess.run(args, cwd=work, env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=75)
            out = result.stdout.decode(errors="replace")
            if verbose:
                print(name, "exit", result.returncode, "events", fixture.events,
                      "failure", fixture.failure, flush=True)
                # Show a bounded diagnostic without echoing binary results.
                for data in (result.stderr.decode(errors="replace"), out):
                    print(re.sub(r"[A-Za-z0-9+/]{100,}", "<omitted>", data)[-850:])
            assert result.returncode == 0 and "image-ok" in out, f"{name} did not finish"
            assert not fixture.failure and len(fixture.events) == 2, fixture.events
            (tool, before), (_, after) = fixture.events
            assert tool and after == before + 1, fixture.events
            logs = list((root / "cyberhand/sessions").glob("*.jsonl"))
            assert len(logs) == 1, len(logs)
            records = [json.loads(line) for line in logs[0].read_text().splitlines()]
            assert len(records) == 2 + run
            assert all(r["role"] == "direct" and r["text"] == "screenshot" for r in records[1:])
            assert not list((root / "cyberhand").rglob("*.jpg"))
            task = records[0]["session"]
            if name == "codex":
                session = next(json.loads(line)["thread_id"] for line in out.splitlines()
                               if '"thread.started"' in line)
                assert records[0]["caller"] == "CODEX_THREAD_ID:" + session
            elif name == "pi":
                session = next(json.loads(line)["id"] for line in out.splitlines()
                               if json.loads(line).get("type") == "session")
            elif name == "dsh":
                session = next(json.loads(line)["sessionId"] for line in out.splitlines()
                               if json.loads(line).get("type") == "session")
            elif name == "opencode":
                session = next(json.loads(line)["sessionID"] for line in out.splitlines()
                               if "sessionID" in line)
            else:
                session = json.loads(out)["session_id"]
            if previous is not None:
                assert session == previous
            previous = session
            print(name, "resumed" if run else "new", "one tool, one new image, no extra user request")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("name", choices=["codex","pi","claude","opencode","gemini","dsh"])
    parser.add_argument("client", type=Path)
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()
    # Real agents may try unrelated network connections on startup.
    # Run only inside a disposable, loopback-only network namespace.
    if {name for _, name in socket.if_nameindex()} != {"lo"} or not os.environ.get("DISPLAY", "").startswith(":"):
        parser.error("use a private Xvfb with a loopback-only network namespace")
    run(args.name, args.client.resolve(strict=True), args.binary.resolve(strict=True), args.verbose)


if __name__ == "__main__":
    main()
