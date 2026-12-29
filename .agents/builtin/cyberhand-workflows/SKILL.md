---
name: cyberhand-workflows
description: Coordinate Harness subagents inside run. Use for dynamic batches, conditional reviews, bounded parallel work, steering a child or stopping one group.
license: MIT
---

# Coordinate work inside run

Put these JavaScript bodies in the `run` tool's `code` field. Supply inputs through its `args` object. Delegate when the task calls for independent judgment. Keep deterministic filtering in JavaScript and give each worker a specific scope, expected output and allowed side effects. Workers share the workspace.

| Need | Interface |
| --- | --- |
| Steer or stop an individual child by ID during this script | `tools.subagent` with `tools.wait` or `tools.stop` |
| Queue independent tasks as capacity becomes available | `workflow(async w => w.parallel([...]))` |
| Derive later tasks from earlier results | `workflow(async w => w.pipeline(items, ...stages))` |
| Continue work across model turns | Use an ordinary model-level `subagent` call outside `run` or resume an inactive child session |

## Branch on a report

For `args.files` containing approved workspace paths, check each file and assign a second review only when requested by the first pass. Use fresh tasks for independent opinions. Route by a fixed label and keep unexpected replies visible.

```js
const files = args.files
const review = workflow(async w => {
    const rows = await w.pipeline(files,
        file => w.agent({
            task: "Read only. Check the total in this file. Reply OK or REVIEW. Path " + JSON.stringify(file)
        }),
        async (first, i) => {
            if (first.status !== "done" || first.message.trim() !== "REVIEW") return first
            return await w.agent({
                task: "Read only. Recompute the total independently. Reply OK or give one discrepancy. Path " + JSON.stringify(files[i])
            })
        },
        (r, i) => ({file: files[i], status: r.status, session: r.session,
                    note: r.status === "done" ? r.message.trim().slice(0, 200) : null}))
    const exceptions = rows.filter(r => r.note !== "OK")
    return {checked: rows.length, totalExceptions: exceptions.length, exceptions: exceptions.slice(0, 50)}
})
return await review.wait()
```

A handle is returned immediately. The callback captures `files`. Each stage receives the previous value and original index. One item may enter review while another is still on its first pass. Results retain input order. Inspect `status` before using `message`. A handoff, cancellation or failure requires attention. A rejected call or thrown exception reaches `wait()` unless handled in the callback.

The example previews 50 exceptions. If the task needs a complete report, save the full list with `await w.tools.write({path: args.output, content: JSON.stringify(exceptions)})` inside the callback when a new output file is authorized. Return the path and count. For large jobs, process smaller input batches.

For independent tasks pass zero-argument functions so the scheduler starts them as slots open.

```js
const group = workflow(async w => w.parallel([
    () => w.agent({task: args.checkTotals}),
    () => w.agent({task: args.checkDates})
]))
const reports = await group.wait()
return reports.map(r => ({status: r.status, session: r.session,
    note: r.status === "done" ? r.message.slice(0, 300) : null}))
```

## Manage one child

```js
const child = await tools.subagent({action: "start", task: args.task})
const report = await tools.wait({id: child.id})
return {status: report.status, session: report.session, message: report.message}
```

While running, use `await tools.subagent({action:"send", id:child.id, task:args.update})` for new guidance. To cancel, collect `await tools.stop({id:child.id})` in place of the wait. These IDs belong to direct starts in this run. The ordinary model-level `wait({})` takes no ID. To resume a finished child, pass `resume: report.session` on a new start. Both start and `w.agent` accept `model` and `resume`.

## Ownership and limits

- `w.agent({task})` queues for a slot and resolves to a report. A direct start at capacity fails immediately. All levels, ordinary children and workflows share `agent.max_subagents`. Each pipeline or parallel batch runs up to `min(max_subagents, 32)` items at once.
- Use `w.tools`, `w.browser`, `w.page` and `w.request` for work owned by this group. A group releases its browsers on exit. Parallel lanes in the same group share its default page. Give concurrent page operations separate targets. Outer tools, other groups and their browsers have independent lifetimes.
- Collect every handle with `await group.wait()` or `await group.stop()` before returning. Stopping an active group drains its operations and child trees and returns `{status:"cancelled"}`. A finished group retains its outcome. Stopping cannot undo shared variable changes, file writes or delivered actions. Check partial effects before retrying.
- Handles expire with the script. Use `/tasks` and `/stop ID` in Harness to stop a whole script. Preserve child session IDs for follow-up. Split large batches to fit 4,096 calls across all stages, at most 64 unclaimed handles and 60 KiB of returned JSON.
