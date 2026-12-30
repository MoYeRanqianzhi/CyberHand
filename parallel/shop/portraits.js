// A second exposure of the shortlisted product pages on the mobile layout.
// Keep the CSS viewport, and resample every character at 7x in the browser.
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(args.origin)) throw Error("Local catalogue only")
const result = []
await browser.open({url:"about:blank"})
try {
    const ctx = await browser.newContext({
        viewport:{width:390, height:844}, deviceScaleFactor:7
    })
    const tab = await ctx.newPage()
    for (const sku of args.codes) {
        await tab.goto(args.origin + "/lamp/" + sku)
        const positions = await tab.evaluate(async () => {
            await document.fonts.ready
            await document.querySelector("img").decode()
            const box = selector => {
                const el=document.querySelector(selector)
                const {x,y,width,height}=el.getBoundingClientRect()
                return {x,y,width,height,text:el.innerText}
            }
            return {
                sku:document.querySelector("main").dataset.sku,
                dimensions:[innerWidth,innerHeight,devicePixelRatio],
                document:[document.body.scrollWidth,document.body.scrollHeight],
                model:box("h1"), unit:box(".unit"), day:box("[data-day]"),
                stock:box("[data-stock]"), shipping:box("[data-shipping]"),
                save:box("button")
            }
        })
        result.push(positions)
        await tab.screenshot({path:sku+"-mobile.png",timeout:80000})
        await tab.locator("button").click()
        const selected = await tab.evaluate(() => document.querySelector("button").getAttribute("aria-pressed"))
        if (selected !== "true") throw Error("Selection lost")
        await tab.screenshot({path:sku+"-saved.png",timeout:80000})
    }
    await ctx.close()
    return result
} finally {
    await browser.close()
}
