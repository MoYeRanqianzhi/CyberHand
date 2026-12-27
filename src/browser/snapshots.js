// Snapshot counters belong to one interpreter scope. Paths stay
// relative to the host's approved directory. The host owns comparison,
// creation and diagnostic files, including for synchronous matchers.
function __chSnapshots(host,delay){
    let index=0
    function options(name,extra,defaults,extension){
        let opts
        if(name!==null && typeof name==="object" && !Array.isArray(name)){
            opts={...defaults,...name}
            name=opts.name
        }else opts={...defaults,...extra}
        if(name===undefined)name=opts.name
        if(Array.isArray(name)){
            if(!name.length || name.some(part=>typeof part!=="string" || !part))throw new TypeError("Expected path segments")
            name=name.join("/")
        }
        const {threshold,maxDiffPixels,maxDiffPixelRatio}=opts
        for(const n of [threshold,maxDiffPixelRatio])if(n!==undefined && !(Number.isFinite(n)&&n>=0&&n<=1))
            throw new TypeError("Expected a threshold and ratio from 0 to 1")
        if(maxDiffPixels!==undefined && (!Number.isInteger(maxDiffPixels)||maxDiffPixels<0))
            throw new TypeError("Expected a non-negative integer maxDiffPixels")
        const update=opts.updateSnapshots??"missing"
        if(!["missing","none"].includes(update))throw new TypeError("updateSnapshots must be missing or none")
        // An invalid option does not consume the next generated name.
        if(name===undefined)name=(opts.autoName??"snapshot")+"-"+(++index)+extension
        if(!name || typeof name!=="string")throw new TypeError("Expected a snapshot name")
        if(opts.snapshotDir)name=opts.snapshotDir+"/"+name
        const request={name,update,suffix:opts.suffix,tolerance:{threshold,maxDiffPixels,maxDiffPixelRatio}}
        return {opts,request}
    }
    function compare(request){
        try{
            return host({...request,action:"compare-snapshot"}).result
        }catch(error){throw new Error(error.error||error.message||String(error))}
    }
    function detail(name,row){
        let text="Snapshot "+name
        if(row.missing)return text+(row.created?" was missing. Created a new baseline for review":" is missing")
        if(row.stable===false)text+=" did not stabilize"
        else if(row.pass)text+=" matched unexpectedly"
        else if(row.pixels!==undefined){
            text+=" differs by "+row.pixels+" pixels (ratio "+row.ratio+")"
            if(row.expectedSize.join()!==row.actualSize.join())
                text+=", expected "+row.expectedSize.join("x")+", received "+row.actualSize.join("x")
        }else if(row.offset!==undefined)text+=" differs at byte "+row.offset
        else text+=" differs"
        if(row.actual)text+=". Actual "+row.actual
        if(row.diff)text+=". Diff "+row.diff
        return text
    }
    return function attach(actual,result,verify,negated,settings,retry){
        const defaults=key=>({snapshotDir:settings.snapshotDir,updateSnapshots:settings.updateSnapshots,
            suffix:settings._case?.snapshotSuffix,autoName:settings._case?._snapshotName,...settings[key]})
        if(settings._case?.project.ignoreSnapshots){
            result.toMatchSnapshot=()=>{}
            if(!(actual instanceof Promise)&&actual?._run){
                result.toHaveScreenshot=async()=>{}
                result.toMatchAriaSnapshot=async()=>{}
            }
            return
        }
        function check(matcher,request,row){
            const success=row.missing || row.stable===false ? negated : row.pass
            verify(success,matcher,()=>detail(request.name,row))
        }
        result.toMatchSnapshot=(name,extra)=>{
            const text=typeof actual==="string"
            if(!text && !(actual instanceof Uint8Array))throw new TypeError("Expected a string or Uint8Array snapshot")
            const {request}=options(name,extra,defaults("toMatchSnapshot"),text?".txt":".bin")
            const data=text?{kind:"text",text:actual}:{kind:"bytes",base64:__chBase64(actual)}
            const row=compare({...request,...data,negated})
            check("toMatchSnapshot",request,row)
        }
        if(actual instanceof Promise || !actual?._run)return
        result.toHaveScreenshot=async(name,extra)=>{
            const {opts,request}=options(name,extra,defaults("toHaveScreenshot"),".png")
            if(!/\.(png|webp)$/i.test(request.name))throw new Error("Expected a .png or .webp screenshot name")
            const timeout=opts.timeout??settings.timeout
            if(!Number.isFinite(timeout)||timeout<0)throw new TypeError("Expected a non-negative screenshot timeout")
            const end=timeout===0?Infinity:Date.now()+timeout
            const capture={animations:"disabled",caret:"hide",scale:"css",type:/\.webp$/i.test(request.name)?"webp":"png"}
            for(const key of ["animations","caret","clip","fullPage","mask","maskColor","omitBackground","scale","style","stylePath"])
                if(opts[key]!==undefined)capture[key]=opts[key]
            const input={...request,kind:"screenshot",negated}
            let previous,latest,row,round=0
            // A single matching frame can be transient. Require a pair
            // under the same tolerances, then compare against the file.
            // Publish diagnostics only for the final failed observation.
            for(;;){
                if(opts.signal?.aborted)throw opts.signal.reason??new Error("Assertion aborted")
                const left=end-Date.now()
                if(latest!==undefined && left<=0)break
                let next
                try{next=await actual._screenshotData({...capture,timeout:Math.min(300000,Math.max(1,left))})}
                catch(error){
                    // A late retry can time out inside the renderer.
                    // Preserve the last complete frame for diagnostics
                    // without hiding a closed page or a selector error.
                    if(latest!==undefined && Date.now()>=end && /timed out|deadline has elapsed/.test(error.message))break
                    throw error
                }
                if(opts.signal?.aborted)throw opts.signal.reason??new Error("Assertion aborted")
                previous=latest
                latest=next.base64
                if(previous!==undefined){
                    row=compare({...input,base64:latest,previous:latest===previous?undefined:previous})
                    if(row.missing || (row.stable && row.pass!==negated))return check("toHaveScreenshot",request,row)
                }
                const wait=Math.min([50,100,200][Math.min(2,round++)],end-Date.now())
                if(wait<=0)break
                await delay(wait)
            }
            const last=compare({...input,base64:latest,unstable:!row?.stable,final:true})
            check("toHaveScreenshot",request,last)
        }
        result.toMatchAriaSnapshot=async(template,extra={})=>{
            const external=typeof template!=="string"
            const opts=external?{...defaults("toMatchAriaSnapshot"),...template}:{...defaults("toMatchAriaSnapshot"),...extra}
            let file
            if(external){
                const {request}=options(opts,undefined,{},".aria.yml")
                file={...request,negated,kind:"aria"}
                const read=compare({...file,read:true})
                if(read.missing){
                    const text=await actual.ariaSnapshot({timeout:opts.timeout??settings.timeout})
                    const row=compare({...file,text})
                    return check("toMatchAriaSnapshot",request,row)
                }
                template=read.template
            }
            const compiled=external && !template?{test:rows=>!rows.length}:__chAriaTemplate(template,opts.children)
            let tree
            try{
                await retry(async timeout=>{
                    tree=await actual._run("aria-snapshot-json",{_expect:true,timeout,boxes:compiled.boxes,mode:compiled.mode})
                    try{verify(tree===null?negated:compiled.test(tree),"toMatchAriaSnapshot")}catch(error){return error}
                },{intervals:[50,100,250],...opts},settings.timeout)
            }catch(error){
                if(!file || !error.matcherResult || tree===null || negated)throw error
                const text=await actual.ariaSnapshot({timeout:opts.timeout??settings.timeout,boxes:compiled.boxes,mode:compiled.mode})
                const row=compare({...file,text})
                check("toMatchAriaSnapshot",file,row)
            }
        }
    }
}
