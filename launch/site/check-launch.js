// Executed by cyberhand run. The loopback address can also be supplied to
// the script by the rehearsal driver when port 49316 is in use.
const origin = args?.origin ?? "http://127.0.0.1:49316"
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(origin)) throw Error("Local rehearsal only")

const sizes = [[1920, 1080], [1366, 768], [820, 1180], [390, 844]]
const routes = ["agenda", "confirmation", "signup"]
const issues = []
let checked = 0

await browser.open({url: "about:blank"})
try {
    for (const [width, height] of sizes) {
        // The denser mobile negative keeps the visitor's CSS viewport
        // unchanged while allowing a close camera move into the footer.
        const ctx = await browser.newContext({
            viewport: {width, height},
            deviceScaleFactor: args?.stills ? (width < 500 ? 5 : 2) : 1
        })
        const tab = await ctx.newPage()
        for (const route of routes) {
            await tab.goto(origin + "/" + route)
            const result = await tab.evaluate(async () => {
                await document.fonts.ready
                const visible = [...document.querySelectorAll("time")]
                    .filter(el => el.getClientRects().length > 0)
                return {
                    lang: document.documentElement.lang,
                    path: document.body.dataset.route,
                    width: innerWidth,
                    height: innerHeight,
                    overflow: document.documentElement.scrollWidth > innerWidth,
                    times: visible.map(el => el.innerText.trim()),
                    positions: visible.map(el => {
                        const {x,y,width,height} = el.getBoundingClientRect()
                        return [x,y,width,height]
                    })
                }
            })
            if (result.width !== width || result.height !== height ||
                result.path !== route || result.overflow) throw Error(JSON.stringify(result))
            const expected = result.lang === "zh" ? "20:00" : "8 PM"
            const found = result.times
            checked += 1
            if (found.length !== 1 || found[0] !== expected) {
                issues.push({route, width, found, expected})
            }
            if (args?.stills) {
                await tab.screenshot({path: route + "-" + width + ".png"})
                // Keep the actual text bounds in a local sidecar through the
                // film server. The script result remains identical without it.
                await tab.evaluate((item) => fetch("/bounds", {
                    method: "POST",body: JSON.stringify(item)
                }).then(response => response.ok),result)
            }
        }
        await ctx.close()
    }
    return {checked, passed: checked - issues.length, issues}
} finally {
    await browser.close()
}
