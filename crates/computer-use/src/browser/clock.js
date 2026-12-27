// This function runs in a document's own realm. The host supplies only
// a timeline. Timer arguments, DOM nodes and callback closures stay here.
function (snapshot) {
    const root = globalThis, key = snapshot.key
    if (Object.hasOwn(root, key)) return
    const NativeDate = Date
    const now = NativeDate.now.bind(NativeDate)
    const monotonic = performance.now.bind(performance)
    const arm = root.setTimeout.bind(root), disarm = root.clearTimeout.bind(root)
    const report = root.reportError?.bind(root) ?? (error => arm(() => {throw error}, 0))
    const cleanup = []
    function patch(object, name, descriptor) {
        const old = Object.getOwnPropertyDescriptor(object, name)
        const installed = {configurable:true, enumerable:old?.enumerable ?? true, ...descriptor}
        Object.defineProperty(object, name, installed)
        cleanup.push(() => {
            // Leave a later replacement made by application code intact.
            const current = Object.getOwnPropertyDescriptor(object, name)
            if (current?.value !== installed.value || current?.get !== installed.get) return
            if (old) Object.defineProperty(object, name, old)
            else Reflect.deleteProperty(object, name)
        })
    }
    const replace = (object, name, value) => patch(object, name, {value, writable:true})
    let state, anchor, generation, advancing, active = true, driving = false
    function resetBase(config) {
        state = {...config.state}
        const elapsed = state.paused ? 0 : Math.max(0, now() - config.real)
        state.ticks += elapsed
        if (!state.fixed) state.now += elapsed
        anchor = monotonic()
        generation = config.generation
    }
    resetBase(snapshot)
    const elapsed = () => (state.paused || advancing) ? 0 : Math.max(0, monotonic() - anchor)
    const ticks = () => state.ticks + elapsed()
    const date = () => state.now + (state.fixed ? 0 : Math.floor(elapsed()))

    // Preserve Date's normal argument conversion, static methods,
    // subclass construction and the callable Date() string result.
    const SimulatedDate = new Proxy(NativeDate, {
        apply() { return new NativeDate(date()).toString() },
        construct(target, args, ctor) {
            return Reflect.construct(target, args.length ? args : [date()], ctor)
        },
        get(target, name, receiver) {
            return name === "now" ? date : Reflect.get(target, name, receiver)
        }
    })
    replace(root, "Date", SimulatedDate)
    replace(NativeDate.prototype, "constructor", SimulatedDate)
    if (root.Temporal?.Now) {
        const {Now, Instant} = root.Temporal
        const instant = () => Instant.fromEpochMilliseconds(date())
        const zoned = (zone = Now.timeZoneId()) => instant().toZonedDateTimeISO(zone)
        replace(Now, "instant", instant)
        replace(Now, "zonedDateTimeISO", zoned)
        replace(Now, "plainDateTimeISO", zone => zoned(zone).toPlainDateTime())
        replace(Now, "plainDateISO", zone => zoned(zone).toPlainDate())
        replace(Now, "plainTimeISO", zone => zoned(zone).toPlainTime())
    }

    // A heap orders deadlines, with the timer ID breaking ties. The map
    // releases cancelled callbacks immediately, including their arguments.
    // Only the closest deadline needs a native wakeup in real time.
    const heap = [], jobs = new Map()
    let serial = 1_000_000_000, wakeup, wakeAt, firing = false
    const before = (a,b) => a.due < b.due || (a.due === b.due && a.id < b.id)
    function push(entry) {
        let i = heap.length
        while (i) {
            const parent = (i - 1) >> 1
            if (!before(entry, heap[parent])) break
            heap[i] = heap[parent]
            i = parent
        }
        heap[i] = entry
    }
    function pop() {
        const first = heap[0], tail = heap.pop()
        if (!heap.length) return first
        let i = 0
        for (;;) {
            let child = i * 2 + 1
            if (child >= heap.length) break
            if (child + 1 < heap.length && before(heap[child + 1], heap[child])) child++
            if (!before(heap[child], tail)) break
            heap[i] = heap[child]
            i = child
        }
        heap[i] = tail
        return first
    }
    function next() {
        while (heap.length && !jobs.has(heap[0].id)) pop()
        return heap[0]
    }
    function cancelWakeup() {
        if (wakeup !== undefined) disarm(wakeup)
        wakeAt = wakeup = undefined
    }
    function schedule() {
        if (!active || advancing || state.paused) return
        const head = next()
        if (head?.due === wakeAt) return
        cancelWakeup()
        if (head) {
            wakeAt = head.due
            wakeup = arm(onTime, Math.min(2147483647, Math.max(0, Math.ceil(wakeAt - ticks()))))
        }
    }
    function onTime() {
        wakeAt = wakeup = undefined
        if (!active || advancing || state.paused) return
        const head = next(), t = ticks()
        if (head && head.due <= t) invoke(pop(), t)
        schedule()
    }
    function invoke(entry, at) {
        const job = jobs.get(entry.id)
        if (job.period) {
            entry.due = at + job.period
            push(entry)
        } else jobs.delete(entry.id)
        firing = true
        try {
            if (job.type === "animation") job.fn.call(root, at)
            else if (job.type === "idle") {
                const start = monotonic()
                job.fn.call(root, {didTimeout:job.expires <= at,
                    timeRemaining:() => Math.max(0, 50 - (monotonic() - start))})
            } else if (typeof job.fn === "function") job.fn.apply(root, job.args)
            else (0, eval)(job.fn)
        } catch (error) {
            if (advancing && !advancing.failed) {
                advancing.failed = true
                advancing.error = error
            }
            report(error)
        } finally {
            if (!advancing) firing = false
        }
    }
    function enqueue(type, fn, delay, args) {
        if (typeof fn !== "function") {
            if (type === "idle" || type === "animation") throw new TypeError("Expected a callback")
            fn = String(fn)
        }
        const t = Math.floor(ticks())
        let ms = Math.max(0, Number(delay) | 0)
        if (type === "animation") ms = 16 - t % 16
        if (firing || type === "interval") ms = Math.max(1, ms)
        const id = ++serial, due = t + ms
        jobs.set(id, {fn, args, type, period:type === "interval" ? ms : 0,
            expires:type === "idle" && args?.timeout != null ? t + Number(args.timeout) : Infinity})
        push({id, due})
        schedule()
        return id
    }
    function clear(id, native) {
        id = Number(id)
        if (!jobs.delete(id)) {
            if (id <= 1_000_000_000) native?.(id)
            return
        }
        if (heap.length > jobs.size * 2 + 64) {
            const kept = heap.filter(entry => jobs.has(entry.id))
            heap.length = 0
            for (const entry of kept) push(entry)
        }
        schedule()
    }
    function installTimers() {
        if (driving) return
        driving = true
        replace(performance, "now", ticks)
        patch(performance, "timeOrigin", {get:() => state.timeOrigin})
        const stamps = new WeakMap()
        patch(Event.prototype, "timeStamp", {get() {
            if (!stamps.has(this)) stamps.set(this, ticks())
            return stamps.get(this)
        }})
        replace(root, "setTimeout", (fn, delay, ...args) => enqueue("timeout", fn, delay, args))
        replace(root, "setInterval", (fn, delay, ...args) => enqueue("interval", fn, delay, args))
        replace(root, "requestAnimationFrame", fn => enqueue("animation", fn))
        if (root.requestIdleCallback)
            replace(root, "requestIdleCallback", (fn, options) => enqueue("idle", fn, 0, options))
        for (const name of ["clearTimeout","clearInterval","cancelAnimationFrame","cancelIdleCallback"]) {
            const original = root[name]?.bind(root)
            if (original) replace(root, name, id => clear(id, original))
        }
        if (root.AbortSignal?.timeout) replace(root.AbortSignal, "timeout", delay => {
            const ms = Number(delay)
            if (!Number.isFinite(ms) || ms < 0 || ms > 2147483647)
                throw new RangeError("Invalid timeout")
            const controller = new AbortController()
            enqueue("timeout", () => controller.abort(new DOMException(
                "signal timed out", "TimeoutError")), ms)
            return controller.signal
        })
    }
    if (state.installed) installTimers()

    async function change(config, mode) {
        if (mode === "reset") {
            active = false
            cancelWakeup()
            jobs.clear()
            heap.length = 0
            for (let i = cleanup.length - 1; i >= 0; --i) cleanup[i]()
            Reflect.deleteProperty(root, key)
            return
        }
        if (generation === config.generation) return
        if (config.state.installed) installTimers()
        cancelWakeup()
        if (mode === "cancel") {
            // The new timeline has already been published to future
            // documents. Skip missed work on cancellation, retaining
            // future deadlines without replaying the abandoned batch.
            const end = config.state.ticks
            while (next()?.due <= end) {
                const entry = pop(), job = jobs.get(entry.id)
                if (job.period) {
                    entry.due = end + job.period
                    push(entry)
                } else jobs.delete(entry.id)
            }
            advancing = undefined
        }
        if (mode === "run" || mode === "jump") {
            if (!advancing || advancing.id !== config.generation)
                advancing = {id:config.generation, failed:false}
            const target = config.state.ticks, started = monotonic()
            for (let i = 0; next()?.due <= target; ++i) {
                if (i >= 256 || (i && monotonic() - started >= 16)) return "more"
                const entry = pop()
                const at = mode === "jump" ? target : entry.due
                if (!state.fixed) state.now = config.state.now - (target - at)
                state.ticks = at
                invoke(entry, at)
                // Zero-delay work queued by this callback, including a
                // microtask, cannot run again at the same virtual instant.
                await Promise.resolve()
                await Promise.resolve()
                firing = false
            }
        }
        const failure = advancing
        advancing = undefined
        firing = false
        resetBase(config)
        schedule()
        if (failure?.failed) throw failure.error
    }
    Object.defineProperty(root, key, {configurable:true, value:change})
}
