# Repeated actions

`cyberhand use` connects to a running service when available. Use `--once` for one local action. Check `execution` for `once` or `daemon`.

1. Check `cyberhand use daemon status`. Start it with `cyberhand use daemon start`.
2. Launch `cyberhand use connect` with pipes. Send one UTF-8 JSON array per line containing the arguments after `use`. Flush and read one JSON result per action.

```jsonl
["list-displays"]
["pointer"]
["screenshot","--region","120","80","640","360"]
```

3. Reuse the screenshot's `session` in the next line, for example `["--session","UUID","wait","100"]` with the actual ID. Repeat any target flags.
4. Keep reading while idle for a final `reason=user_stop`. A visible coordinate cursor retains physical input between actions. Close stdin to release it and disconnect.

On Wayland a connection can reuse its own portal grant. A read-only grant may need a second prompt for input. Closing stdin releases the grant. The desktop can revoke it while the connection is idle.

An `annotate` command can start the service automatically. Closing the bridge keeps its ink. Send per-session edits as ordinary actions. Use a separate CLI call for cross-session [annotation controls](desktop.md#screen-annotations).

`cyberhand use daemon stop` stops the service for all clients and releases every drawing and recovery checkpoint.
