// Run inside CyberHand's embedded interpreter. The film crew supplies the
// loopback origin and a fresh screenshot directory for each take. In the
// short form of the command the rehearsal site listens on port 49316.
const origin = args?.origin ?? "http://127.0.0.1:49316"
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(origin)) throw Error("Local rehearsal only")

const layouts = [[1920, 1080], [1366, 768], [820, 1180], [390, 844]]
const pages = ["agenda", "confirmation", "signup"]
const expected = "20:00"
const issues = []
let checked = 0

await browser.open({url: "about:blank"})
try {
    for (const [width, height] of layouts) {
        await page.setViewportSize({width, height})
        for (const route of pages) {
            await page.goto(origin + "/" + route)
            // Read what the visitor sees. A hidden desktop time can be
            // correct even while the mobile sticky bar is still wrong.
            const observed = await page.evaluate(() => {
                const clocks = [...document.querySelectorAll("time")]
                    .filter(el => el.getClientRects().length > 0)
                return {
                    width: innerWidth,
                    route: document.body.dataset.route,
                    times: clocks.map(el => el.innerText.trim())
                }
            })
            if (observed.width !== width || observed.route !== route) {
                throw Error("Unexpected viewport or route")
            }
            checked += 1
            if (observed.times.length !== 1 || observed.times[0] !== expected) {
                issues.push({route, width, found: observed.times, expected})
            }
            // This optional path uses CyberHand's own screenshot operation.
            // The root is explicitly limited to this take by the caller.
            if (args?.stills) await page.screenshot({path: route + "-" + width + ".png"})
        }
    }
    return {checked, passed: checked - issues.length, issues}
} finally {
    await browser.close()
}
