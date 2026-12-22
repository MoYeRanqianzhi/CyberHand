"""Check read-only stdio capture from one external caller or a shared host.

Only observes a 64 x 48 region per display with cursor rendering disabled.
Use --xvfb exclusively on a fresh 1600 x 900 Xvfb desktop with no window
manager. Requires Pillow to verify pixels, and psutil for --idle on Windows.
No image bytes are printed or sent over the network.
"""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import io
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

from PIL import Image
from benchmark import observe_idle
from resident import environment, flags, invoke


@contextmanager
def bridge(binary, env, work):
    with subprocess.Popen([binary, "mcp", "--no-cursor"], cwd=work, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, creationflags=flags) as p:
        # A new executable can spend much longer inside process creation
        # than the same path on its next launch. Report that part separately.
        spawned = time.perf_counter()

        def write(message):
            data = message if isinstance(message, bytes) else json.dumps(message).encode()
            p.stdin.write(data + b"\n")
            p.stdin.flush()

        def read():
            raw = p.stdout.readline()
            assert raw, "MCP server exited"
            msg = json.loads(raw)
            assert msg["jsonrpc"] == "2.0"
            return msg

        def call(rid, method="tools/call", *, code=None, **params):
            request = dict(jsonrpc="2.0", method=method, params=params)
            if rid is None:
                write(request)
                return
            write(dict(request, id=rid))
            reply = read()
            assert reply["id"] == rid, (rid, reply.get("id"))
            if code is not None:
                assert reply["error"]["code"] == code
                return
            assert "error" not in reply, reply.get("error")
            return reply["result"]

        try:
            yield call, write, read, p.pid, spawned
        finally:
            p.stdin.close()
            assert p.wait(timeout=12) == 0
            assert not p.stdout.read(), "unexpected receipt at EOF"


def decode(data, color=None):
    assert not data["isError"], data["content"][-1].get("text")
    image, meta = data["content"]
    assert image["type"] == "image" and image["mimeType"] == "image/jpeg"
    assert meta["type"] == "text"
    info = json.loads(meta["text"])
    assert info["status"] == "ok" and "path" not in info and "jpeg_base64" not in info
    assert info["cursor"] is False
    jpeg = base64.b64decode(image["data"], validate=True)
    pixels = Image.open(io.BytesIO(jpeg))
    assert pixels.format == "JPEG" and pixels.size == (info["width"], info["height"]) == (64, 48)
    if color is not None:
        assert all(abs(x - color) < 3 for x in pixels.convert("RGB").getpixel((20, 20)))
    return info


def observe(binary, env, work, targets, samples, idle):
    launch_env = dict(env, CODEX_THREAD_ID="launcher", CYBERHAND_SESSION="not-a-task")
    start = time.perf_counter()
    with bridge(binary, launch_env, work) as (call, write, read, pid, spawned):
        call(1, "tools/list", code=-32002)
        ready = time.perf_counter()
        init = call(2, "initialize", protocolVersion="2025-11-25", capabilities={},
                    clientInfo=dict(name="codex-mcp-client", version="1"))
        assert init["protocolVersion"] == "2025-11-25"
        assert init["capabilities"] == {"tools": {}}
        call(None, "notifications/initialized")
        assert call(3, "ping") == {}
        tools = call(4, "tools/list")["tools"]
        assert {t["name"] for t in tools} == {"screenshot", "list_displays"}
        assert all(t["annotations"]["readOnlyHint"] for t in tools)
        catalog = time.perf_counter()
        reply = call("outputs", name="list_displays")
        enumerated = time.perf_counter()
        displays = json.loads(reply["content"][0]["text"])["data"]["displays"]
        assert displays and not list(work.parent.rglob("*.jsonl"))
        if targets:
            assert {tuple(d["origin"]) for d in displays} == set(targets)
        # The first reply rejects a pre-initialization request. Measure the
        # actual handshake and native display discovery after that boundary.
        print("Popen, first reply, handshake + catalog, displays (ms)",
              *(round((b - a) * 1000, 3) for a, b in (
                  (start, spawned), (spawned, ready), (ready, catalog), (catalog, enumerated))))
        region = [0, 0, 64, 48]

        def snap(i, caller, **args):
            return call(i, name="screenshot", arguments=dict(region=region, **args),
                        _meta={"threadId": caller})

        for d in displays:
            info = decode(snap("new", "a", display=d["id"]), targets.get(tuple(d["origin"])))
            assert info["origin"] == d["origin"] and info["display"] == d["id"]
        a = info["session"]
        # The same server services multiple conversations in one directory.
        # A new identified caller must never inherit the other one's task.
        assert snap(7, "b", resume=True)["isError"]
        b = decode(snap(8, "b"))["session"]
        assert b != a
        assert decode(snap(9, "a", resume=True))["session"] == a
        assert decode(snap(10, "b", resume=True))["session"] == b
        assert decode(snap(11, "a", session=b))["session"] == b
        assert snap(12, "a", display="missing-output")["isError"]
        for args in ({"path":"bad"}, {"region":[1,2,3]}, {"region":[0,0,-1,1]},
                     {"resume":True,"session":b}, {"command":"click"}):
            call(13, name="screenshot", arguments=args, code=-32602)
        call(14, name="click", arguments={}, code=-32602)
        call(15, "tools/list", cursor="missing", code=-32602)
        call(16, "other", code=-32601)
        write(b"{")
        assert read()["error"]["code"] == -32700
        write(b"x" * (520 * 1024))
        assert read()["error"]["code"] == -32600
        assert call(17, "ping") == {}
        # Output may be asynchronous. Compare IDs rather than positions.
        for i in range(4):
            write(dict(jsonrpc="2.0", id=f"pending-{i}", method="tools/call", params={
                "name":"screenshot","arguments":{"session":b if i % 2 else a,"region":region}
            }))
        found = {}
        for _ in range(4):
            msg = read()
            found[msg["id"]] = decode(msg["result"])["session"]
        assert found == {f"pending-{i}": b if i % 2 else a for i in range(4)}
        timings = []
        for i in range(samples):
            start = time.perf_counter_ns()
            data = snap(i+100, "a", session=a)
            info = decode(data)
            timings.append((time.perf_counter_ns()-start) / 1e6)
            assert info["session"] == a
        stats("MCP current call", timings)
        if idle:
            observe_idle(pid, idle, connected=True)
            assert decode(snap("after-idle", "a", session=a))["session"] == a
    assert not list(work.parent.rglob("*.jpg"))
    assert not any("base64" in p.read_text(encoding="utf-8") for p in work.parent.rglob("*.jsonl"))

    # The UUID returned in the tool result can be used directly by use.
    def simple(env, *args):
        return invoke(binary, env, "--once", "--no-cursor", *args, "screenshot", "--region", *map(str, region),
                      "--base64", cwd=work)

    assert simple(dict(env, CODEX_THREAD_ID="a"), "--continue")["session"] == a
    assert simple(env, "--session", b)["session"] == b
    ids = ["PI_SESSION_ID", "OPENCODE_SESSION_ID", "CLAUDE_CODE_SESSION_ID",
           "GEMINI_SESSION_ID", "DSH_SESSION_ID"]
    with ThreadPoolExecutor(max_workers=2) as group:
        tasks = list(group.map(lambda k: simple(dict(env, **{k:"same"}))["session"], ids))
    assert len(set(tasks)) == len(ids)
    for name, task in zip(ids, tasks):
        assert simple(dict(env, **{name:"same"}), "--continue")["session"] == task

    with bridge(binary, dict(env, PI_SESSION_ID="same", CODEX_THREAD_ID="outer"), work) as (call, *_):
        meta = {"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"pi","version":"1"},
                "io.modelcontextprotocol/clientCapabilities":{}}
        discovery = call(1, "server/discover", _meta=meta)
        assert discovery["supportedVersions"] == ["2026-07-28"] and discovery["resultType"] == "complete"
        assert discovery["ttlMs"] == 0 and discovery["cacheScope"] == "private"
        catalog = call(2, "tools/list", _meta=meta)
        assert len(catalog["tools"]) == 2 and catalog["resultType"] == "complete"
        assert catalog["ttlMs"] == 0 and catalog["cacheScope"] == "private"
        result = call(3, name="screenshot", arguments=dict(resume=True, region=region), _meta=meta)
        assert decode(result)["session"] == tasks[0] and result["resultType"] == "complete"
        meta["io.modelcontextprotocol/clientInfo"]["name"] = "unidentified"
        call(4, name="screenshot", arguments={"resume":True}, _meta=meta, code=-32602)
        assert decode(call(5, name="screenshot", arguments={"session":a,"region":region}, _meta=meta))["session"] == a
        call(6, "tools/list", code=-32002)
    print("Scoped task IDs, six host variable families, stateless requests and image delivery passed")
    for path in (False, True):
        times = []
        for _ in range(samples):
            start = time.perf_counter_ns()
            switches = [] if path else ["--base64"]
            result = invoke(binary, env, "--once", "--no-cursor", "--session", a, "screenshot", "--region",
                            *map(str, region), *switches, cwd=work)
            assert result["cursor"] is False and result["session"] == a
            image = Path(result["path"]).read_bytes() if path else base64.b64decode(result["jpeg_base64"])
            assert Image.open(io.BytesIO(image)).size == (64, 48)
            times.append((time.perf_counter_ns()-start) / 1e6)
        stats("One-shot CLI " + ("file" if path else "Base64"), times)


def stats(label, values):
    print(label, "n", len(values), "p50/p95 (ms)", round(statistics.median(values), 3),
          round(sorted(values)[math.ceil(.95 * len(values)) - 1], 3))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=10)
    parser.add_argument("--idle", type=float, default=0,
                        help="observe the connected server for this many seconds, then take another screenshot")
    parser.add_argument("--xvfb", action="store_true", help="create two outputs on a private 1600x900 Xvfb")
    args = parser.parse_args()
    if args.samples <= 0:
        parser.error("choose a positive sample count")
    if not math.isfinite(args.idle) or args.idle < 0:
        parser.error("choose a non-negative idle duration")
    targets = {}
    if args.xvfb:
        if os.name == "nt" or not os.environ.get("DISPLAY", "").startswith(":"):
            parser.error("--xvfb requires an isolated Xvfb display")
        import displays
        bounds, marker, _, _ = displays.xvfb()
        for i, (x, y, _, _) in enumerate(bounds):
            marker(x, y, not i)
            targets[x, y] = 0 if i else 255
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory) / "work"
        work.mkdir()
        observe(args.binary.resolve(), environment(Path(directory)), work, targets, args.samples, args.idle)


if __name__ == "__main__":
    main()
