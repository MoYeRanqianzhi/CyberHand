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
        const comparator=opts._comparator??opts.comparator??"pixelmatch"
        if(!["pixelmatch","ssim-cie94"].includes(comparator))throw new TypeError("Unknown screenshot comparator")
        for(const n of [threshold,maxDiffPixelRatio])if(n!==undefined && !(Number.isFinite(n)&&n>=0&&n<=1))
            throw new TypeError("Expected a threshold and ratio from 0 to 1")
        if(maxDiffPixels!==undefined && (!Number.isInteger(maxDiffPixels)||maxDiffPixels<0))
            throw new TypeError("Expected a non-negative integer maxDiffPixels")
        const update=opts.updateSnapshots??"missing"
        if(!["missing","none"].includes(update))throw new TypeError("updateSnapshots must be missing or none")
        // An invalid option does not consume the next generated name.
        if(name===undefined){
            name=(opts.autoName??"snapshot")+"-"+(++index)+extension
            if(opts._owner)opts._owner._snapshotIndex=index
        }
        if(!name || typeof name!=="string")throw new TypeError("Expected a snapshot name")
        if(opts.snapshotDir)name=opts.snapshotDir+"/"+name
        const request={name,update,suffix:opts.suffix,stepId:defaults._owner?._assertionId(),comparator,tolerance:{threshold,maxDiffPixels,maxDiffPixelRatio}}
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
        if(row.previous)text+=". Previous "+row.previous
        if(row.actual)text+=". Actual "+row.actual
        if(row.diff)text+=". Diff "+row.diff
        return text
    }
    return function attach(actual,result,verify,negated,settings,retry){
        const defaults=key=>({snapshotDir:settings.snapshotDir,updateSnapshots:settings.updateSnapshots,
            suffix:settings._case?.snapshotSuffix,autoName:settings._case?._snapshotName,_owner:settings._case,...settings[key]})
        if(settings._case?.project.ignoreSnapshots){
            result.toMatchSnapshot=()=>{}
            if(!(actual instanceof Promise)&&actual?._run){
                result.toHaveScreenshot=async()=>{}
                result.toMatchAriaSnapshot=async()=>{}
            }
            return
        }
        function check(matcher,request,row){
            // Keep diagnostics in TestInfo before a hard matcher can
            // throw, and let later hooks inspect soft failures too.
            if(row.attachments && settings._case){
                settings._case.attachments.push(...row.attachments)
                if(row.stepId!==undefined)settings._case.steps[row.stepId].attachments.push(...row.attachments)
            }
            if(row.updated)return
            // Default test mode collects all missing baselines in one
            // attempt. A retry must not silently turn that review green.
            if(row.review && settings._case){
                settings._case._record(new Error(detail(request.name,row)))
                return
            }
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
            const defaultsForShot=defaults("toHaveScreenshot")
            const {opts,request}=options(name,extra,defaultsForShot,defaultsForShot.type==="webp"?".webp":".png")
            if(!/\.(png|webp)$/i.test(request.name))throw new Error("Expected a .png or .webp screenshot name")
            const timeout=opts.timeout??settings.timeout
            if(!Number.isFinite(timeout)||timeout<0)throw new TypeError("Expected a non-negative screenshot timeout")
            const end=timeout===0?Infinity:Date.now()+timeout
            const capture={animations:"disabled",caret:"hide",scale:"css",type:/\.webp$/i.test(request.name)?"webp":"png"}
            for(const key of ["animations","caret","clip","fullPage","mask","maskColor","omitBackground","scale","style","stylePath"])
                if(opts[key]!==undefined)capture[key]=opts[key]
            const input={...request,kind:"screenshot",negated}
            // A connected browser can collect a stable new baseline
            // in one call. For an existing file keep every comparison
            // here so the server never receives private reference bytes.
            if(actual._canExpect?.() && !negated && timeout>0 && compare({...input,read:true}).missing){
                const row=await actual._expectScreenshotData({...capture,timeout,signal:opts.signal,
                    ...request.tolerance,comparator:request.comparator})
                if(!row.actual)return verify(false,"toHaveScreenshot",()=>row.message??"No stable screenshot")
                return check("toHaveScreenshot",request,compare({...input,base64:row.actual,
                    previous:row.previous,unstable:!row.passed,final:true}))
            }
            let previous,latest,round=0
            // A matching baseline passes on the first observation. After
            // a mismatch or when generating a new file, compare adjacent
            // captures before deciding what to publish. Negated checks
            // pass immediately on the first difference.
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
                if(negated || previous===undefined){
                    const probe=compare({...input,base64:latest,probe:true})
                    if(!probe.missing && probe.pass!==negated)return check("toHaveScreenshot",request,probe)
                }else{
                    const row=compare({...input,base64:latest,previous:latest===previous?undefined:previous})
                    if(row.missing || row.stable){
                        if(row.missing || row.pass)return check("toHaveScreenshot",request,row)
                        break
                    }
                }
                const wait=Math.min([100,250,500,1000][Math.min(3,round++)],end-Date.now())
                if(wait<=0)break
                await delay(wait)
            }
            if(opts.signal?.aborted)throw opts.signal.reason??new Error("Assertion aborted")
            const last=compare({...input,base64:latest,previous:negated?undefined:previous,
                unstable:!negated && previous===undefined,final:true})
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
                if(read.missing || read.regenerate){
                    const text=await actual.ariaSnapshot({timeout:opts.timeout??settings.timeout})
                    const row=compare({...file,text})
                    return check("toMatchAriaSnapshot",request,row)
                }
                template=read.template
            }
            const mode=settings._case?.config.updateSnapshots
            const site=!external && !negated && mode && mode!=="none" && (mode==="changed" || mode==="all" || !template.trim())
                ? compare({kind:"inline-site"}) : undefined
            const inline=async()=>{
                const text=await actual.ariaSnapshot({timeout:opts.timeout??settings.timeout})
                const row=compare({kind:"inline",text,site})
                return check("toMatchAriaSnapshot",{name:row.file},row)
            }
            if(!external && !negated && mode && mode!=="none" && (mode==="all" || !template.trim()))
                return inline()
            const compiled=external && !template?{test:rows=>!rows.length}:__chAriaTemplate(template,opts.children)
            let tree
            try{
                await retry(async timeout=>{
                    tree=await actual._run("aria-snapshot-json",{_expect:true,timeout,boxes:compiled.boxes,mode:compiled.mode})
                    try{verify(tree===null?negated:compiled.test(tree),"toMatchAriaSnapshot")}catch(error){return error}
                },{intervals:[50,100,250],...opts},settings.timeout)
            }catch(error){
                if(!error.matcherResult || tree===null || negated)throw error
                if(!file){
                    if(mode==="changed")return inline()
                    throw error
                }
                const text=await actual.ariaSnapshot({timeout:opts.timeout??settings.timeout,boxes:compiled.boxes,mode:compiled.mode})
                const row=compare({...file,text})
                check("toMatchAriaSnapshot",file,row)
            }
        }
    }
}
