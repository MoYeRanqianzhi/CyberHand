// A callback and its caller share ordinary lexical values. The native
// methods belong to just this invocation, including when saved for later.
function workflow(body) {
    if (typeof body !== "function") throw new TypeError("workflow expects a callback")
    const native = __openWorkflow()
    let stopped = false
    let closing
    function close() {
        if (!closing) closing = Promise.resolve(native.close())
        return closing
    }

    // Bound the number of promises as well as the actual workers. Each
    // lane advances one item through all its stages without waiting for
    // any other lane. Only the returned array follows the input order.
    async function pipeline(items, ...stages) {
        if (closing) throw new Error("workflow is closed")
        if (!Array.isArray(items) || items.length > 4096 ||
            !stages.length || stages.some(fn => typeof fn !== "function")) {
            throw new TypeError("pipeline expects up to 4096 items and stage functions")
        }
        const count = items.length
        const results = new Array(count)
        let next = 0
        let failed = false
        async function lane() {
            while (!closing && !failed && next < count) {
                const index = next++
                let value = items[index]
                try {
                    for (const stage of stages) {
                        if (closing || failed) return
                        value = await stage(value, index)
                    }
                } catch (error) {
                    failed = true
                    throw error
                }
                results[index] = value
            }
        }
        await Promise.all(Array.from({length: Math.min(count, native.width)}, lane))
        return results
    }
    function parallel(tasks) {
        if (!Array.isArray(tasks) || tasks.some(fn => typeof fn !== "function")) {
            throw new TypeError("parallel expects an array of functions")
        }
        return pipeline(tasks, fn => fn())
    }

    // Observe a failure even if the caller is awaiting another handle.
    // A second wait reads the same result and never starts a second run.
    let finish
    const result = new Promise(resolve => { finish = resolve })
    async function execute() {
        let outcome
        const defaults={}
        try {
            const api = native.tools.browser ? __browserAPI(native.tools.browser,native.delay,defaults) : {}
            const value = await body({...api, tools:native.tools, agent:native.agent, pipeline, parallel})
            api.expect?._finish()
            outcome = {value}
        } catch (error) {
            outcome = {error}
        }
        // A subscription is owned by its workflow. Finish the last
        // bounded read before deciding whether any user call was dropped.
        await defaults.finishListeners?.()
        if (await close() && !("error" in outcome)) {
            outcome = {error:new Error("Await every workflow operation before returning")}
        }
        finish(outcome)
    }
    execute()
    async function wait() {
        const outcome = await result
        native.claim()
        if (stopped) return {status:"cancelled"}
        if ("error" in outcome) throw outcome.error
        return outcome.value
    }
    async function stop() {
        if (!closing) {
            stopped = true
            await close()
            // The callback may still be awaiting a promise owned by its
            // caller. Only the group's own work needs to drain.
            finish({})
        }
        return wait()
    }
    return {wait, stop}
}
