// Let CyberHand read the published comparison controls as an ordinary
// viewer. Use the same origin for the paired PNGs. No network access or
// canvas readback is needed by the distributed offline viewer itself.
if(!/^http:\/\/127\.0\.0\.1:\d+$/.test(args.origin))throw Error("Loopback only")
const results=[]
await browser.open({url:"about:blank"})
try{
    for(const [width,height,scale] of [[1440,960,1],[820,1180,1.25],[390,844,3],[320,720,1]]){
        const ctx=await browser.newContext({viewport:{width,height},deviceScaleFactor:scale})
        const tab=await ctx.newPage()
        const lang=width===390?"en":"zh"
        await tab.goto(args.origin+"/Proof/index.html#"+lang)
        const read=await tab.evaluate(async ({lang,names})=>{
            const $=id=>document.getElementById(id)
            const canvas=$("scene")
            const fail=(ok,message)=>{if(!ok)throw Error(innerWidth+"px "+message)}
            const refresh=()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
            async function loaded(){
                const start=performance.now()
                while(canvas.dataset.loaded!=="true"){
                    fail($("error").hidden&&performance.now()-start<8000,"loading crops")
                    await new Promise(r=>setTimeout(r,24))
                }
                await refresh()
                fail(document.documentElement.scrollWidth<=innerWidth,"horizontal overflow")
                fail(canvas.width===Math.round(canvas.clientWidth*devicePixelRatio)||
                     Math.abs(canvas.width-canvas.getBoundingClientRect().width*devicePixelRatio)<=1,
                     "device pixels "+[canvas.width,canvas.clientWidth,devicePixelRatio])
            }
            const selected=id=>$(id).getAttribute("aria-pressed")==="true"
            const labels=()=>[...$("takes").children]
            await document.fonts.ready
            await loaded()
            fail(labels().length===names.length&&selected("lang-"+lang),"first language")
            fail(selected("split")&&selected("one"),"initial scale")
            const count=[]
            for(const code of [lang,lang==="en"?"zh":"en"]){
                $("lang-"+code).click()
                await loaded()
                for(const i of names.keys()){
                    labels()[i].click()
                    await loaded()
                    for(const [button,link,suffix] of [["before","raw","-source.png"],["after","decoded",".png"]]){
                        $(button).click()
                        fail(selected(button)&&$("edge").hidden,"single view")
                        fail($(link).href.endsWith("/"+code+"/"+names[i]+suffix),"crop file")
                        const img=new Image()
                        img.src=$(link).href
                        await img.decode()
                        // The loupe's initial anchor is optical. Move to
                        // the top left for a fixed, integer-aligned test.
                        const mini=$("map")
                        if(!mini.hidden){
                            const rect=mini.getBoundingClientRect()
                            fail(rect.width>0&&rect.height>0,"thumbnail")
                            canvas.dispatchEvent(new KeyboardEvent("keydown",{key:"Home"}))
                        }
                        const w=Math.min(img.width,canvas.width),h=Math.min(img.height,canvas.height)
                        const x=Math.floor((canvas.width-w)/2),y=Math.floor((canvas.height-h)/2)
                        const ref=document.createElement("canvas")
                        ref.width=w;ref.height=h
                        const g=ref.getContext("2d")
                        g.drawImage(img,0,0)
                        const a=canvas.getContext("2d").getImageData(x,y,w,h).data
                        const b=g.getImageData(0,0,w,h).data
                        for(let v=0;v<a.length;v++)if(a[v]!==b[v])throw Error([innerWidth,names[i],code,button,v])
                        count.push(w*h)
                    }
                    $("split").click()
                    fail(!$("edge").hidden,"divider")
                    const shift=key=>$("edge").dispatchEvent(new KeyboardEvent("keydown",{key}))
                    shift("Home")
                    fail($("edge").getAttribute("aria-valuenow")==="0","home")
                    for(let p=0;p<25;p++)shift("ArrowRight")
                    fail($("edge").getAttribute("aria-valuenow")==="50","arrow")
                    for(const id of ["fit","two","four","one"]){
                        $(id).click()
                        fail(selected(id),"scale "+id)
                        if(id==="fit")fail($("map").hidden,"fit")
                    }
                }
            }
            $("lang-"+lang).click()
            labels()[0].click()
            await loaded()
            fail($("movie").href.endsWith("/index.html#"+lang),"return link")
            fail($("sheet").href.endsWith("/CyberHand-"+lang+"-details.png"),"detail sheet")
            return {count:count.length,pixels:count.reduce((a,b)=>a+b,0)}
        },{names:args.names,lang})
        if(width>=390)await tab.screenshot({path:"split-"+width+".png"})
        // Also exercise a deep link to a single take. The actual screen
        // grab is compared to the decoded PNG outside the browser.
        const name=args.names.find(k=>k.endsWith("-phone"))
        await tab.goto(args.origin+"/Proof/index.html?detail#"+lang+"/phone")
        const area=await tab.evaluate(async ()=>{
            const picture=document.getElementById("scene")
            const start=performance.now()
            while(picture.dataset.loaded!=="true"){
                if(performance.now()-start>9000)throw Error("Loading phone")
                await new Promise(r=>setTimeout(r,30))
            }
            if(!document.getElementById("decoded").href.includes("-phone.png"))throw Error("Deep link failed")
            document.getElementById("after").click()
            await new Promise(r=>setTimeout(r,200))
            const {left,top,width,height}=picture.getBoundingClientRect()
            return {left,top,width,height,dpr:devicePixelRatio,backing:[picture.width,picture.height]}
        })
        await tab.screenshot({path:"actual-"+width+".png"})
        results.push({width,height,scale,lang,name,area,...read})
        await ctx.close()
    }
    return results
}finally{
    await browser.close()
}
