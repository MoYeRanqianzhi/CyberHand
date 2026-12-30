// Click through the standalone example. The chart should take over only
// *after* the video plays to the end. A frozen cover is not sufficient.
if(!/^http:\/\/127\.0\.0\.1:\d+$/.test(args.origin)) throw Error("Local presentation only")
await browser.open({url:"about:blank"})
try {
    const ctx=await browser.newContext({viewport:{width:1280,height:820}})
    const tab=await ctx.newPage()
    await tab.goto(args.origin+"/index.html")
    const result=await tab.evaluate(async (lang)=>{
        if(document.documentElement.lang!==lang) throw Error("Language")
        const $=id=>document.getElementById(id)
        const screen=document.querySelector("#advance img")
        const movie=$("opener")
        const sequence=[]
        async function read(n){
            await screen.decode()
            if(screen.naturalWidth*9!==screen.naturalHeight*16) throw Error("Slide size")
            if(!screen.src.endsWith("/0"+n+".png")||screen.parentElement.hidden)
                throw Error("Missing slide "+n)
            if(!document.querySelector("output").innerText.startsWith("0"+n)) throw Error("Counter")
            sequence.push(n)
        }
        await read(1)
        $("advance").click()
        await read(2)
        let frames=0
        const tick=()=>{frames++;if(!movie.ended)movie.requestVideoFrameCallback(tick)}
        movie.requestVideoFrameCallback(tick)
        await new Promise((resolve,reject)=>{
            const timer=setTimeout(()=>reject(Error("Start cue")),12000)
            movie.addEventListener("ended",()=>{clearTimeout(timer);resolve()},{once:true})
            $("next").click()
        })
        if(movie.videoWidth!==3840||movie.videoHeight!==2160||movie.duration!==2.5)
            throw Error("Opening clip")
        await read(3)
        if(!screen.alt.includes("2,480")) throw Error("Chart")
        $("next").click()
        await read(4)
        $("advance").click()
        await read(1)
        return {sequence,frames}
    },args.lang)
    await ctx.close()
    return result
}finally{
    await browser.close()
}
