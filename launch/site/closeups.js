// Film a second negative at the original CSS widths. The browser shapes
// every glyph at the new device density. No enlarging a previous PNG or
// placing fresh text over an old capture. This is outside the 12 checks.
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(args.origin)) throw Error("Local rehearsal only")
const plates = [
    ["footer",390,844,8,{x:0,y:550,width:390,height:294}],
    ["desktop",1920,1080,5,{x:0,y:130,width:1000,height:880}]
]
const results = []
await browser.open({url:"about:blank"})
try {
    for (const [name,width,height,ratio,clip] of plates) {
        const ctx = await browser.newContext({
            viewport:{width,height},deviceScaleFactor:ratio
        })
        const tab = await ctx.newPage()
        await tab.goto(args.origin+"/signup")
        const time = await tab.evaluate(async () => {
            await document.fonts.ready
            const clock = [...document.querySelectorAll("time")].find(el=>el.getClientRects().length)
            const {x,y,width,height} = clock.getBoundingClientRect()
            return {text:clock.innerText.trim(),bounds:[x,y,width,height],ratio:devicePixelRatio}
        })
        await tab.screenshot({path:name+".png",clip,timeout:80000})
        results.push({name,width,height,clip,time})
        await ctx.close()
    }
    return results
} finally {
    await browser.close()
}
