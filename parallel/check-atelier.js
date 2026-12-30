// Exercise the same control surface used by the shot. The two desktop
// photographs are only accepted after a real draw, layer change and reset.
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(args.origin)) throw Error("Loopback only")
const results = []
await browser.open({url:"about:blank"})
try {
    const ctx = await browser.newContext({viewport:{width:2208,height:1242},deviceScaleFactor:2})
    for (const lang of ["zh","en"]) {
        const tab = await ctx.newPage()
        await tab.goto(args.origin+"/Twin-koi-"+lang+".html")
        const state = await tab.evaluate(async () => {
            for (let i=0; i<300&&!document.body.dataset.ready; i++)
                await new Promise(resolve => setTimeout(resolve,100))
            await document.fonts.ready
            const canvas=document.querySelector("canvas")
            const {x,y,width,height}=canvas.getBoundingClientRect()
            return {ready:document.body.dataset.ready, detail:document.querySelector("#message").textContent,
                count:document.querySelector("#count").textContent,
                t:canvas.dataset.t,rect:[x,y,width,height]}
        })
        if (state.ready !== "true" || state.t !== "649") throw Error(JSON.stringify(state))
        // A single lossless PNG of the entire high-frequency drawing
        // can exceed the per-call result budget. Keep vertical tiles at
        // the original pixel density. The page is stationary between calls.
        async function expose(state) {
            for(let y=0;y<1242;y+=207)
                await tab.screenshot({path:lang+"-"+state+"-"+y+".png",
                    clip:{x:0,y,width:2208,height:207},timeout:80000})
        }
        await expose("full")
        await tab.locator("#red").click()
        const hidden=await tab.evaluate(()=>document.querySelector("#red").getAttribute("aria-pressed"))
        if (hidden!=="false") throw Error("Layer did not turn off")
        await tab.locator("#reset").click()
        const phases = await tab.evaluate(() => {
            const bar=document.querySelector("#bar")
            return [0,89,154,221].map(t => {
                bar.value=String(t)
                bar.dispatchEvent(new Event("input",{bubbles:true}))
                return [document.querySelector("canvas").dataset.t,document.querySelector("#count").textContent]
            })
        })
        if (phases[3][0]!=="221" || phases[0][1]===phases[3][1]) throw Error("No progress")
        await expose("desk")
        // Register the on-screen scrubber and counter against each
        // matching exposure. Only the lower strip of the desk moves.
        for(let t=178;t<=276;t++) {
            const applied=await tab.evaluate(t=>{
                const bar=document.querySelector("#bar")
                bar.value=String(t)
                bar.dispatchEvent(new Event("input",{bubbles:true}))
                return document.querySelector("canvas").dataset.t
            },t)
            if(+applied!==t)throw Error("Stale drawing")
            await tab.screenshot({path:lang+"-"+t+".png",
                clip:{x:0,y:1161,width:2208,height:81},timeout:80000})
        }
        results.push({lang,state,phases})
        await tab.close()
    }
    await ctx.close()
    return results
} finally {
    await browser.close()
}
