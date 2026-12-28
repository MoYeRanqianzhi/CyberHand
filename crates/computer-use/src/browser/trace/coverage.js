// Each trace chunk gets a fresh binding in every document. A WeakMap keeps
// a private cursor per instrumented file. Reading a trace must not reset
// application counters or interfere with another observer of the page.
key => {
    const port = globalThis[key]
    if (typeof port !== "function" || port.collect) return
    const previous = new WeakMap()
    function counters(now, old) {
        const current = Object.create(null), changes = Object.create(null)
        for (const [id, value] of Object.entries(now || {})) {
            if (!Number.isSafeInteger(value) || value < 0) continue
            current[id] = value
            // Instrumentation may reset all counters while reusing the map.
            const delta = value >= old?.[id] ? value - old[id] : value
            if (delta) changes[id] = delta
        }
        return [current, changes]
    }
    function collect(baseline = false) {
        // document.open() clears window event listeners without necessarily
        // replacing its global. Re-arming the same function is idempotent.
        addEventListener("pagehide", hide, true)
        const data = Object.create(null)
        let any = false
        for (const [file, record] of Object.entries(globalThis.__coverage__ || {})) {
            if (!record || typeof record !== "object") continue
            const old = previous.get(record)
            const [statements, s] = counters(record.s, old?.statements)
            const [functions, f] = counters(record.f, old?.functions)
            const branches = Object.create(null), b = Object.create(null)
            for (const [id, counts] of Object.entries(record.b || {})) {
                if (!Array.isArray(counts)) continue
                const [current, changes] = counters(counts, old?.branches[id])
                branches[id] = current
                if (Object.keys(changes).length) b[id] = counts.map((_, i) => changes[i] || 0)
            }
            previous.set(record, {statements, functions, branches, reported: !baseline})
            if (baseline) continue
            const row = {path: file, s, f, b}
            if (!old?.reported) {
                // Send maps even for files with no hits. Later samples carry
                // only changes to counters, including positional branches.
                row.statementMap = record.statementMap || {}
                row.fnMap = record.fnMap || {}
                row.branchMap = record.branchMap || {}
            } else if (!Object.keys(s).length && !Object.keys(f).length && !Object.keys(b).length) {
                continue
            }
            data[file] = row
            any = true
        }
        if (any) return JSON.stringify(data)
    }
    function hide() {
        // A cross-origin navigation can destroy the last live document of
        // an origin before the next action. Send directly to its own host
        // binding without leaving any site storage behind.
        try {
            const packet = collect()
            if (packet) port(packet)
        } catch {}
    }
    port.collect = () => { try { return collect() } catch {} }
    port.dispose = () => {
        removeEventListener("pagehide", hide, true)
        delete port.collect
        delete port.dispose
        if (globalThis[key] === port) delete globalThis[key]
    }
    try { collect(true) } catch {}
}
