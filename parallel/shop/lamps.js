// Run with the local catalogue open. No login, model, vendor or checkout.
const origin = args?.origin ?? "http://127.0.0.1:49327"
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(origin)) throw Error("Local catalogue only")
const count = 40
const latest = 3
const quotes = []
let blue = 0, available = 0

await browser.open({url:"about:blank"})
try {
    // Read the catalogue as a visitor would. The order changes between
    // collections. A product ID is stable and serves as the join key.
    const ctx = await browser.newContext({viewport:{width:1280, height:820}})
    const tab = await ctx.newPage()
    await tab.goto(origin + "/")
    const pages = await tab.evaluate(() =>
        [...document.querySelectorAll("a[data-item]")].map(a => a.pathname))
    if (pages.length !== 96 || new Set(pages).size !== pages.length)
        throw Error("Incomplete collection")
    for (const path of pages) {
        await tab.goto(origin + path)
        const item = await tab.evaluate(async () => {
            await document.fonts.ready
            await document.querySelector("img").decode()
            const read = k => document.querySelector("[data-"+k+"]").dataset[k]
            return {
                sku: read("sku"), name: document.querySelector("h1").innerText,
                color: read("color"), stock: +read("stock"), day: +read("day"),
                unit: +read("unit"), shipping: +read("shipping")
            }
        })
        if (args?.stills) await tab.screenshot({path:item.sku+".png"})
        if (item.color !== "blue") continue
        blue++
        if (item.stock < count) continue
        available++
        if (item.day > latest) continue
        const total = count * item.unit + item.shipping
        quotes.push({...item, total})
    }
    quotes.sort((a, b) => a.total - b.total)
    await ctx.close()
    return {checked: pages.length, blue, available, count, quotes}
} finally {
    await browser.close()
}
