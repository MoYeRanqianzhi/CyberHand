# Write a CyberHand script

| Input | Entry point |
| --- | --- |
| One operation on the current document | `cyberhand browser -s work eval "document.title"` runs in the web page |
| A function on an open tab | `cyberhand browser -s work run-code 'async page => await page.title()'` |
| A script body with top-level `await` and `return` | `cyberhand run --file inspect.ts` or `--file -` for UTF-8 stdin |
| A spec with `test()`, fixtures or projects | [`cyberhand test`](testing.md) |

Review source and imports first. Pass values as data. `run --args` accepts any JSON value and defaults to `null`. For `run-code` use `async (page, input) => …` with `--arg` or `--arg-file=inputs.json`. Keep private values out of command history.

```sh
cyberhand run --args '[3,5,8]' 'return args.reduce((sum, n) => sum + n, 0)'
cyberhand run 'return Object.keys(tools)'
cyberhand run --browser-controller review --browser-session work --browser-id UUID 'return await page.title()'
```

The first returns `result: 16`. The last requires the [existing browser](browser.md#choose-the-target) with that controller, name and instance UUID. Inspect `status` before using `result`. Return a small JSON value explicitly. Console output and object handles are unsuitable as results.

## Browser script

Use the injected `browser`, `page` and `expect`. This example owns a fresh browser. Run it under an unused browser session with `cyberhand run --browser-session demo --file inspect.js --args '{"query":"blue"}'`.

```js
await browser.open({url: "data:text/html,<label>Query<input></label>"})
try {
    const field = page.getByLabel("Query")
    await field.fill(args.query)
    await expect(field).toHaveValue(args.query)
    return {query: await field.inputValue()}
} finally {
    await browser.close()
}
```

For a borrowed session omit the launch and close. Use `browser.page(args.tab)` to bind a known tab ID. Locators resolve when used. Prefer labels, roles and test IDs to generated selectors. Pass values to page code as a separate argument, e.g. `await page.evaluate(name => document.title.includes(name), args.name)`. Page functions cannot capture script variables.

Register a wait before the action that triggers it. For example, on a page where **Preview** opens a new tab, use this body.

```js
const pending = page.waitForEvent("popup", {timeout: 5000})
await page.getByRole("link", {name: "Preview"}).click()
const preview = await pending
await preview.waitForLoadState()
return {tab: preview.id(), title: await preview.title()}
```

## Imports and file access

- The embedded interpreter exposes `tools.browser`, `tools.computer_use`, `tools.annotate` and optionally `tools.computer_exec`. It has no general file API, shell, Node runtime, subagents or `workflow`. Rust performs tool operations. A web page can make network requests.
- Use literal imports from `playwright` or `playwright-core` and `expect` from `@playwright/test`. Static imports, `require("playwright")` and `await import("playwright")` work. The built-in `path`, `url` and `buffer` helpers support the `node:` prefix. For a project requiring Node APIs or other packages, retain its runtime and use a compatible [SDK connection](browser.md#existing-browsers-and-servers).
- `cyberhand run --module-root ./scripts --file ./scripts/main.ts` links reviewed local JS, TS and JSON imports under that directory. TypeScript is transformed without type checking. The entry and imports must fit the 128 KiB linked source limit.
- `--browser-root ./artifacts` independently permits browser file operations such as uploads, screenshots and downloads inside an existing directory. Use relative paths and new output filenames. A script cannot grant itself a root.

## Desktop observations

Get a unique window ID from `cyberhand use --input accessibility list-windows`. For example, pass `--args '{"window":"ID"}'` to this script to list its text fields.

```js
const window_id = args.window
const result = await tools.computer_use({window_id, observe:"snapshot"})
return result.data[0].nodes.filter(n => n.role === "textfield" && n.ref_id)
    .map(n => ({name:n.name, ref:n.ref_id}))
```

- Await every call. Keep returned JSON within 60 KiB. Desktop calls share one session. Keep the window selector and session when using a reference. Read back a field with `{window_id,actions:[{type:"read",ref}]}` and check `data[0].node.value`.
- Send up to 32 ordered `actions` and an optional trailing `observe` per call. Separate accessibility operations from coordinate gestures. For example, `{actions:[{type:"click",at:[120,80]}],observe:"screenshot"}` uses primary display pixels. Supply `display` for another screen and use its local coordinates. Inspect the returned JPEG `path` before continuing.
- Only operations that produce data add entries to the `data` array. Request `pointer` and `list-displays` separately for `data.at` and `data.displays`. These queries start no session.
- Use `await tools.annotate({edits:[{type:"arrow",points:[[40,50],[180,90]]}]})` for temporary ink. For an image, use `screenshot:true` with the latest script screenshot. Marks disappear on exit.
- A failed desktop call ends the script. Check `calls`, `executed`, `failed_index` and `partial` before retrying. Ctrl+C stops the script. On `reason=user_stop` wait for the user.

On an error, check the affected application before replaying any action. `executed` counts confirmed desktop operations and can be zero even after a browser change.

## Delegate a desktop step

Check `typeof tools.computer_exec === "function"` before delegating. This check is offline. The call sends the task, relevant session history and observations to the [configured execution model](configuration.md#select-defaults-in-configjson) and may incur charges.

```js
if (!tools.computer_exec) throw new Error("Check exec.model, exec.effort and exec.speed")
const window_id = args.window
const report = await tools.computer_exec({task: args.task, window_id})
if (report.status !== "done") return report
const view = await tools.computer_use({window_id, observe: "snapshot"})
return {message: report.message, controls: view.data[0].nodes.length}
```

- Supply a nonempty `task`. An `app` or `window_id` selects accessibility. Otherwise the worker prefers coordinates when supported. Use `input: "accessibility"` or `input: "coordinate"` to require a mode. Only coordinates accept `display`.
- Both desktop tools share one foreground pointer and session. Omit `pointer_id` and `background`. The worker uses `exec.model`, `exec.effort`, `exec.speed` and, for coordinates, `exec.vision`. Scripts cannot override them.
- Check the worker's `status` and `message`. A normal `handoff` returns control to the script. A user stop ends the entire script. One delegation counts as one call, and its confirmed `actions` contribute to the outer `executed` total.
