// Exercise the deliverable with CyberHand's own isolated browser. All
// media stays on loopback. Mute the playback trials on the editor's desk.
if (!/^http:\/\/127\.0\.0\.1:\d+$/.test(args.origin)) throw Error("Loopback only")
const trials = []
await browser.open({url:"about:blank"})
try {
    for (const [width,height] of [[1440,1050],[820,1140],[390,844],[320,665]]) {
        const ctx = await browser.newContext({
            viewport:{width,height},deviceScaleFactor:width===390?3:1
        })
        const tab = await ctx.newPage()
        await tab.goto(args.origin+"/index.html"+(width===390?"#en":""))
        const poster = await tab.evaluate(async () => {
            await document.fonts.ready
            const movie = document.querySelector("video")
            movie.muted = true
            const image = new Image()
            image.src = movie.poster
            await image.decode()
            const logo = document.querySelector(".brand img")
            await logo.decode()
            await new Promise(r=>setTimeout(r,750))
            if(scrollY>0) throw Error("Fragment moved the controls")
            return [image.naturalWidth,image.naturalHeight,logo.naturalWidth]
        })
        if (poster.join()!=="1920,1080,256") throw Error("Poster "+poster)
        if (width>=390) await tab.screenshot({path:"poster-"+width+".png"})
        const states = await tab.evaluate(async (options) => {
            const $ = id=>document.getElementById(id)
            const movie = $("movie")
            const pause = ms=>new Promise(r=>setTimeout(r,ms))
            const check = (test,name)=>{
                if (!test) throw Error(innerWidth+"px "+name+" "+movie.currentSrc)
            }
            // Let the browser finish replacing a media resource before
            // testing its metadata, current cue or presented video width.
            async function until(ok,what) {
                const start = performance.now()
                while(!ok()) {
                    if (movie.error) throw Error(movie.error.message)
                    check(performance.now()-start < 12000,what+" timeout")
                    await pause(20)
                }
            }
            const loaded=()=>movie.readyState>=1 && !movie.seeking
            const painted=()=>movie.readyState>=2 && !movie.seeking
            const first=innerWidth===390?"en":"zh"
            const second=first==="en"?"zh":"en"
            const results=[]
            async function record(lang,width,subtitles) {
                await until(loaded,"metadata")
                await pause(75)
                const file="CyberHand-"+lang+"-"+(width===3840?"4K60":"1080p60")+".mp4"
                check(movie.currentSrc.endsWith("/"+file),"wrong media")
                check(movie.videoWidth===width&&movie.videoHeight*16===width*9,"size")
                check(Math.abs(movie.duration-options.duration)<.001,"duration")
                check(document.documentElement.lang.startsWith(lang),"locale")
                check(document.documentElement.scrollWidth<=innerWidth,"horizontal overflow")
                check($("chapters").childElementCount===options.times.length,"chapter count")
                check($("problem").hidden,"playback error")
                check($("use-"+lang).getAttribute("aria-pressed")==="true","language toggle")
                check($(width===3840?"uhd":"hd").getAttribute("aria-pressed")==="true","format toggle")
                check($("download").href===movie.currentSrc,"download")
                check($("srt").href.endsWith("/CyberHand-"+lang+".srt"),"caption download")
                check($("poster").href.endsWith("/CyberHand-"+lang+"-cover.png"),"poster download")
                check($("detail").href.endsWith("/Proof/index.html#"+lang),"UHD detail")
                check($("drawing").href.endsWith("/Proof/Koi/Twin-koi-"+lang+".html"),"drawing")
                check($("ingredients").href.endsWith("/Proof/All-Hands-"+lang+".zip"),"sample kit")
                const base="/Proof/Launch/"+lang+"/"
                check($("plate").href.endsWith(base+"signups.png")&&
                      $("chartArt").src===$("plate").href&&$("chartCopy").href===$("plate").href,
                      "chart art")
                check($("dataCopy").href.endsWith(base+"signups.xlsx")&&
                      $("deckCopy").href.endsWith(base+"launch.pptx"),"editable examples")
                check($("excerpt").href.endsWith(base+"CyberHand-"+lang+"-chart-15s.mp4"),"chart sequence")
                if(options.duration>100){
                    const art=new Image()
                    art.src=$("plate").href
                    await art.decode()
                    check(art.naturalWidth===4416&&art.naturalHeight===2484,"original slide")
                }
                const active=[...movie.textTracks].filter(t=>t.mode!=="disabled")
                check(active.length===(subtitles?1:0),"captions")
                if(subtitles) {
                    check(active[0].mode==="hidden","caption placement")
                    check(!$("reading").hidden&&$("reading").getBoundingClientRect().top>=
                          movie.getBoundingClientRect().bottom,"caption strip")
                    check(active[0].language===lang,"caption language")
                    check(active[0].cues.length===options.cues,"cue count")
                }
                const rect=movie.getBoundingClientRect()
                check(Math.abs(rect.width*9/16-rect.height)<1,"aspect")
                results.push([file,subtitles,Number(movie.currentTime.toFixed(3)),rect.width])
            }
            await record(first,3840,false)
            check(!$("firstPlay").hidden&&!movie.controls,"cover")
            $("firstPlay").click()
            await until(()=>movie.currentTime>.06&&movie.controls,"first play")
            movie.pause()
            check($("firstPlay").hidden,"released native controls")
            movie.currentTime=1.45
            await until(painted,"first picture")
            $("subtitles").click()
            await record(first,3840,true)
            $("use-"+second).click()
            await record(second,3840,true)
            await until(painted,"language")
            check(movie.paused&&Math.abs(movie.currentTime-1.45)<.04,"language position")
            const track=[...movie.textTracks].find(t=>t.mode!=="disabled")
            check(track.activeCues?.length===1,"subtitle on picture")
            check($("reading").textContent===track.activeCues[0].text,"inline cue")
            movie.playbackRate=1.25
            movie.volume=.44
            await movie.play()
            await until(()=>movie.currentTime>1.72,"play")
            const origin=movie.currentTime
            $("hd").click()
            await until(()=>painted()&&!movie.paused&&movie.currentTime>origin,"resume")
            movie.pause()
            check(movie.currentTime<origin+1.8,"playing position")
            check(movie.muted&&movie.volume===.44&&movie.playbackRate===1.25,"preferences")
            await record(second,1920,true)
            $("use-"+first).click()
            await record(first,1920,true)
            // Jump from the last chapter back to the opening. This tests
            // byte ranges near the tail as well as all subtitle regions.
            const visited=[]
            const chapters=[...$("chapters").children]
            for(let i=chapters.length-1;i>=0;i--) {
                const at=options.times[i]/60
                if(at>=options.duration)continue
                if(i===chapters.length-1)scrollTo(0,document.documentElement.scrollHeight)
                chapters[i].click()
                const box=movie.getBoundingClientRect()
                check(box.top>=-1&&box.bottom<=innerHeight+1,"chapter picture out of view")
                await until(()=>painted()&&movie.currentTime>=at-.002,"chapter "+i)
                movie.pause()
                check(Math.abs(movie.currentTime-at)<1.5,"chapter time "+i)
                check(chapters[i].getAttribute("aria-current")==="true","chapter state "+i)
                visited.push(i)
            }
            $("subtitles").click()
            $("uhd").click()
            await record(first,3840,false)
            movie.currentTime=options.duration>100?6001/60:3.05
            await until(painted,"final picture")
            await pause(750)
            return {results,visited}
        },{duration:args.duration,times:args.times,cues:args.cues})
        trials.push({width,height,states})
        if(width>=390)await tab.screenshot({path:"picture-"+width+".png"})
        if(args.duration>100&&[1440,390].includes(width)){
            await tab.evaluate(async()=>{
                document.getElementById("plate").scrollIntoView({block:"center"})
                const art=document.getElementById("chartArt")
                await art.decode()
                if(!art.alt||art.getBoundingClientRect().width<180)throw Error("Chart link")
                // Load the same short file the card links to, without
                // launching a tab or playing the review audio aloud.
                const sample=document.createElement("video")
                sample.preload="metadata"
                sample.muted=true
                await new Promise((resolve,reject)=>{
                    sample.onloadedmetadata=resolve
                    sample.onerror=()=>reject(Error("Chart preview"))
                    sample.src=document.getElementById("excerpt").href
                })
                if(sample.videoWidth!==1920||Math.abs(sample.duration-15)>.001)throw Error("Chart duration")
                sample.removeAttribute("src")
                sample.load()
            })
            await tab.screenshot({path:"artwork-"+width+".png"})
            await tab.evaluate(()=>scrollTo(0,0))
        }
        // Inspect a native input cue as actually typeset below the
        // image. The editor can spot native-control or safe-area issues
        // that a count of active cues alone would miss.
        if(width===1440||width===390) {
            await tab.evaluate(async ()=>{
                const movie=document.getElementById("movie")
                movie.currentTime=3.05
                document.getElementById("subtitles").click()
                const until=performance.now()+10000
                while(movie.seeking||movie.readyState<2) {
                    if(performance.now()>until)throw Error("caption seek")
                    await new Promise(r=>setTimeout(r,35))
                }
                await new Promise(r=>setTimeout(r,550))
            })
            await tab.screenshot({path:"captions-"+width+".png"})
            // Compare the same presentation time after the browser
            // has resampled both distributions to the inline viewport.
            await tab.evaluate(async ()=>{
                document.getElementById("hd").click()
                const movie=document.getElementById("movie")
                const until=performance.now()+10000
                while(movie.seeking||movie.readyState<2||movie.videoWidth!==1920) {
                    if(performance.now()>until)throw Error("HD comparison")
                    await new Promise(r=>setTimeout(r,35))
                }
                if(Math.abs(movie.currentTime-3.05)>.01)throw Error("HD frame drift")
                // The native media controls finish their buffering
                // animation a little after the decoded image is ready.
                await new Promise(r=>setTimeout(r,1850))
            })
            await tab.screenshot({path:"captions-hd-"+width+".png"})
            if(args.duration>100) {
                // Verify the optional text does not name the cursor
                // before it is visible. Exercise the same transition
                // in both the native overlay and the mobile strip.
                for(const [frame,show] of [[7162,false],[7254,true],[7539,true]]){
                    await tab.evaluate(async ({frame,show})=>{
                        const movie=document.getElementById("movie")
                        const active=[...movie.textTracks].find(t=>t.mode!=="disabled")
                        const until=performance.now()+10000
                        movie.currentTime=frame/60
                        while(movie.seeking||movie.readyState<2||active.activeCues?.length!==Number(show)) {
                            if(performance.now()>until)throw Error("Final cue "+frame)
                            await new Promise(r=>setTimeout(r,35))
                        }
                        await new Promise(r=>setTimeout(r,300))
                        const expected=active.activeCues[0]?.text||""
                        if(document.getElementById("reading").textContent!==expected)throw Error("Final strip "+frame)
                    },{frame,show})
                    if(show)await tab.screenshot({path:"caption-"+frame+"-"+width+".png"})
                    if(frame===7254) {
                        // A real click on unlinked text gives the test
                        // the activation the Fullscreen API needs. The
                        // distributed player uses native media controls.
                        await tab.evaluate(()=>{
                            const movie=document.getElementById("movie")
                            document.getElementById("headline").addEventListener("click",
                                ()=>movie.requestFullscreen(),{once:true})
                        })
                        await tab.locator("#headline").click()
                        await tab.evaluate(async ()=>{
                            const video=document.getElementById("movie")
                            const track=[...video.textTracks].find(t=>t.mode!=="disabled")
                            const limit=performance.now()+5000
                            while(document.fullscreenElement!==video||track.mode!=="showing"){
                                if(performance.now()>limit)throw Error("Enter full screen")
                                await new Promise(r=>setTimeout(r,40))
                            }
                            await new Promise(r=>setTimeout(r,450))
                            const cue=track.activeCues[0]
                            if(!document.getElementById("reading").hidden||!cue||cue.snapToLines)
                                throw Error("Full-screen text")
                            const {width:w,height:h}=video.getBoundingClientRect()
                            const bottom=50+50*(w*9/16)/h
                            // In portrait, keep the text close to the
                            // picture. In landscape, leave an inset
                            // inside the clear margin above the cursor.
                            if(h>w ? !(cue.line>bottom&&cue.line<bottom+5) :
                                      !(cue.line>1&&cue.line<6))
                                throw Error("Caption edge "+cue.line+"% at "+w+" x "+h)
                        })
                        await tab.screenshot({path:"fullscreen-"+width+".png"})
                        await tab.evaluate(async ()=>{
                            const video=document.getElementById("movie")
                            const track=[...video.textTracks].find(t=>t.mode!=="disabled")
                            await document.exitFullscreen()
                            const limit=performance.now()+5000
                            while(track.mode!=="hidden"||document.getElementById("reading").hidden){
                                if(performance.now()>limit)throw Error("Exit full screen")
                                await new Promise(r=>setTimeout(r,40))
                            }
                        })
                    }
                }
            }
        }
        // Review links choose the first frame of an insert, preserve the
        // language and expose the native controls without playing any audio.
        if(args.duration>100&&[1440,390].includes(width)){
            for(const [pickup,frame] of Object.entries(args.pickups)){
                const lang=width===390?"en":"zh"
                const review=await ctx.newPage()
                await review.goto(args.origin+"/index.html#"+lang+"-"+pickup)
                await review.evaluate(async ({frame,lang})=>{
                    const movie=document.getElementById("movie")
                    const limit=performance.now()+15000
                    while(movie.readyState<2||movie.seeking||Math.abs(movie.currentTime-frame/60)>.003){
                        if(movie.error||performance.now()>limit)throw Error("No pickup at "+frame)
                        await new Promise(r=>setTimeout(r,50))
                    }
                    if(!movie.currentSrc.endsWith("-"+lang+"-4K60.mp4")||!movie.paused||
                        !movie.controls||!document.getElementById("firstPlay").hidden)
                        throw Error("Review link "+frame)
                },{frame,lang})
                await review.screenshot({path:pickup+"-"+width+".png"})
                // Seeking to the edit point alone cannot show how the
                // completed graph reads. Inspect it both in the deck
                // and on stage. Retain native controls on pause, and
                // ensure even a wrapped caption sits below the picture.
                for(const n of pickup==="voice"?[2182]:[3500,3911]){
                    await review.evaluate(async n=>{
                        const movie=document.getElementById("movie")
                        const toggle=document.getElementById("subtitles")
                        const reading=document.getElementById("reading")
                        if(toggle.getAttribute("aria-pressed")!=="true")toggle.click()
                        movie.currentTime=(n+.5)/60
                        const limit=performance.now()+12000
                        while(movie.readyState<2||movie.seeking||reading.hidden||!reading.textContent){
                            if(movie.error||performance.now()>limit)throw Error("No caption at "+n)
                            await new Promise(r=>setTimeout(r,40))
                        }
                        await new Promise(r=>setTimeout(r,400))
                        if(reading.getBoundingClientRect().top<movie.getBoundingClientRect().bottom||
                           document.documentElement.scrollWidth>innerWidth||
                           Math.floor(movie.currentTime*60)!==n)throw Error("Insert layout at "+n)
                    },n)
                    await review.screenshot({path:"insert-"+n+"-"+width+".png"})
                    // On a paused phone the native transport covers the
                    // tick marks. Let the viewer reveal those pixels and
                    // recover the controls without leaving this frame.
                    await review.evaluate(async()=>{
                        const control=document.getElementById("clean")
                        if(control.hidden)throw Error("Missing frame inspection")
                        control.click()
                        const movie=document.getElementById("movie")
                        if(movie.controls||!movie.paused||control.hidden||
                           document.documentElement.scrollWidth>innerWidth)throw Error("Clean picture")
                        await new Promise(r=>setTimeout(r,250))
                    })
                    await review.screenshot({path:"clear-"+n+"-"+width+".png"})
                    await review.evaluate(n=>{
                        const movie=document.getElementById("movie")
                        document.getElementById("clean").click()
                        if(!movie.controls||!movie.paused||Math.floor(60*movie.currentTime)!==n)
                            throw Error("Restore controls at "+n)
                    },n)
                }
                await review.close()
            }
        }
        await ctx.close()
    }
    return trials
} finally {
    await browser.close()
}
