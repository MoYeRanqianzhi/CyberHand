# Repeated calls and the desktop service

Use the ordinary CLI for occasional work. It connects to a compatible local service if present, otherwise runs once. `cyberhand use --once screenshot` always runs in the current process. Check `execution` for `once` or `daemon`.

For repeated work, check `cyberhand use daemon status` and start the service on the target desktop with `cyberhand use daemon start` when appropriate. Match the user, privileges, desktop and configuration home across clients. Check a version warning before submitting input. `cyberhand use daemon stop` cancels active work and disconnects **all** clients, so avoid stopping a shared service just to close one connection.

## Keep one client alive

Launch `cyberhand use connect` with pipes after starting the service. Write one UTF-8 JSON array of strings per line, using only the arguments after `use`. Flush and read a full JSON receipt before sending the next line. The first two examples are observation queries.

```jsonl
["list-displays"]
["pointer"]
["screenshot","--region","120","80","640","360"]
```

Each line selects its own task and screen. Capture the returned UUID from the screenshot. To continue that task from a Python caller, build the next line as `json.dumps(["--session", receipt["session"], "wait", "100"]) + "\n"`. Avoid `--once`, service commands, model calls and nested connections in this stream. The request including its session metadata must fit within 512 KiB.

- Retain a reader while thinking. The idle connection can receive a final `reason=user_stop` even without a pending request. Clear queued input, consume the final receipt and wait for the user. A broken write can leave this receipt readable.
- A visible coordinate cursor keeps the input lease between actions. To yield it, close stdin or, if the cursor policy permits, send `["--no-cursor","wait","0"]`. Closing stdin leaves the service running.
- A disconnected client cannot tell whether an outstanding action reached the application. Reobserve before considering a retry. Never retry across a user stop.
