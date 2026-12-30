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
                check($("detail").href.endsWith("/CyberHand-"+lang+"-details.png"),"UHD detail")
                const active=[...movie.textTracks].filter(t=>t.mode!=="disabled")
                check(active.length===(subtitles?1:0),"captions")
                if(subtitles) {
                    check(active[0].mode===(innerWidth<=630?"hidden":"showing"),"caption placement")
                    check($("reading").hidden===(innerWidth>630),"caption strip")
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
            if(innerWidth<=630) check($("reading").textContent===track.activeCues[0].text,"phone cue")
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
                chapters[i].click()
                await until(()=>painted()&&movie.currentTime>=at-.002,"chapter "+i)
                movie.pause()
                check(Math.abs(movie.currentTime-at)<1.5,"chapter time "+i)
                check(chapters[i].getAttribute("aria-current")==="true","chapter state "+i)
                visited.push(i)
            }
            $("subtitles").click()
            $("uhd").click()
            await record(first,3840,false)
            movie.currentTime=options.duration>7?options.times[8]/60+11.125:1.45
            await until(painted,"final picture")
            await pause(750)
            return {results,visited}
        },{duration:args.duration,times:args.times,cues:args.cues})
        trials.push({width,height,states})
        if(width>=390)await tab.screenshot({path:"picture-"+width+".png"})
        // Inspect the first two-line cue as actually typeset over the
        // image. The editor can spot native-control or safe-area issues
        // that a count of active cues alone would miss.
        if(width===1440||width===390) {
            await tab.evaluate(async ()=>{
                const movie=document.getElementById("movie")
                movie.currentTime=1.55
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
                if(Math.abs(movie.currentTime-1.55)>.01)throw Error("HD frame drift")
                // The native media controls finish their buffering
                // animation a little after the decoded image is ready.
                await new Promise(r=>setTimeout(r,1850))
            })
            await tab.screenshot({path:"captions-hd-"+width+".png"})
        }
        await ctx.close()
    }
    return trials
} finally {
    await browser.close()
}
