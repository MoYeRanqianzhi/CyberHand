// Test declarations are collected without opening a browser. The host
// schedules groups of case IDs. Replaying the same declarations in a
// fresh interpreter gives each worker its own lexical and fixture state.
function __chSuite(api,browserDefaults) {
    const signal=command=>{
        try{return tools.testRunner(command)}
        catch(error){throw new Error(error.error??String(error))}
    }
    // Ask for a source position synchronously, while the test call is
    // still on the VM stack. Only reviewed functions run as JS. New
    // actions use ordinary locators, including their waits and events.
    browserDefaults.perform=async(page,task,callback)=>{
        if(typeof task!=="string" || !task.trim())throw new TypeError("Expected a page.perform task")
        if(callback!==undefined && typeof callback!=="function")throw new TypeError("Expected a replay function")
        const id=signal({event:"performBegin",task,replay:callback!==undefined})
        return step(task,async()=>{
            if(id===null)return callback(page)
            let success=false
            try{
                while(true){
                    const snapshot=await page.ariaSnapshot()
                    const plan=signal({event:"performPlan",id,snapshot:snapshot.slice(0,16000)})
                    for(const op of plan.steps){
                        let target=page[op.locator](...op.args)
                        if(op.index!==null)target=target.nth(op.index)
                        await target[op.method](...op.params)
                    }
                    if(plan.done)break
                }
                success=true
            }finally{
                signal({event:"performEnd",id,success})
            }
        })
    }
    const list=value=>value===undefined?[]:Array.isArray(value)?value:[value]
    const annotation=(type,description)=>({type,description})
    function locks(value){
        const names=list(value)
        if(names.some(name=>typeof name!=="string"))throw new TypeError("Expected details.lock to be a string or an array of strings")
        return [...names]
    }
    function group(title,details,mode){
        return {title,details,mode,locks:locks(details.lock),use:{},modifiers:[],beforeAll:[],beforeEach:[],afterEach:[],afterAll:[]}
    }
    const root=group("",{})
    const stack=[root],cases=[],titles=new Set()
    let current,invoking,stages=[],active,aborted
    const running=new Set()
    // Scope-private sentinels distinguish control flow from user errors
    // even when the error has the same name as a modifier.
    const skip={},skipStep={}
    function here(){
        if(!current)throw new Error("No running test")
        return current
    }
    function collecting(){
        if(active)throw new Error("Tests, fixtures and hooks must be declared before execution")
        return stack.at(-1)
    }
    function modify(name,condition=true,description){
        // With no predicate a lone string is the annotation itself.
        // Named tests with callbacks were already handled at declaration.
        if(typeof condition==="string" && description===undefined){
            description=condition
            condition=true
        }
        if(!condition)return
        if(!current){
            collecting().modifiers.push({name,condition,description,location:__chCallLocation()})
            return
        }
        const info=here()
        info.annotations.push(annotation(name,description))
        if(name==="slow")info.setTimeout(info.timeout*3)
        else if(name==="fail")info.expectedStatus="failed"
        else {info.expectedStatus="skipped";throw skip}
    }
    function addCase(definitions,kind,title,...values){
        collecting()
        const fn=values.pop(),details=values[0]??{}
        if(typeof title!=="string"||!title||typeof fn!=="function")throw new TypeError("Expected a test title and callback")
        const path=[...stack.slice(1).map(g=>g.title).filter(Boolean),title]
        const key=JSON.stringify(path)
        if(titles.has(key))throw new Error("Duplicate test title "+path.join(" › "))
        titles.add(key)
        cases.push({id:cases.length,title,path,kind,fn,details,locks:locks(details.lock),
            definitions,groups:[...stack],location:__chCallLocation()})
    }
    function describe(mode,kind,title,...values){
        collecting()
        if(typeof title==="function"){values=[title];title=""}
        const fn=values.pop()
        if(typeof title!=="string"||typeof fn!=="function")throw new Error("Expected a describe callback")
        const g=group(title,values[0]??{},mode)
        g.kind=kind
        g.id=cases.length
        stack.push(g)
        try{
            if(fn()?.then)throw new TypeError("Describe callbacks must be synchronous")
        }finally{stack.pop()}
    }
    function configure(options){
        const suite=collecting()
        if(options.mode!==undefined && !["default","serial","parallel"].includes(options.mode))
            throw new Error("Unknown describe mode")
        if(options.lock!==undefined)suite.locks.push(...locks(options.lock))
        for(const key of ["mode","retries","timeout"])if(options[key]!==undefined)suite[key]=options[key]
    }
    const describeApi=mode=>{
        const fn=(...a)=>describe(mode,null,...a)
        for(const kind of ["only","skip","fixme"])fn[kind]=(...a)=>describe(mode,kind,...a)
        return fn
    }
    const describeRoot=Object.assign(describeApi(undefined),{
        configure,serial:describeApi("serial"),parallel:describeApi("parallel")
    })
    // A boxed step moves the observable failure to its public call
    // site. Do not rewrite the Error object owned by the test.
    const boxes=new WeakMap()
    function failure(e,ancestors=[]){
        const issue={message:String(e?.message??e?.error??e).slice(0,4096),stack:String(e?.stack??"").slice(0,8192)}
        if(!(e instanceof Error) && !issue.stack)issue.value=issue.message
        if(e instanceof Error){
            const frames=boxes.get(e)??(!ancestors.length?invoking?.box:undefined)
            if(frames)issue.stack=(issue.message+"\n"+frames).slice(0,8192)
        }
        // A matcher with a custom message need not mention expect() in
        // the text. Retain its name independently from the rendered error.
        if(typeof e?.matcherResult?.name==="string")issue.matcherName=e.matcherResult.name.slice(0,128)
        const snapshot=e?.matcherResult?.ariaSnapshot
        if(typeof snapshot==="string")issue.errorContext=snapshot.slice(0,8192)
        // Causes may refer to each other. Serialize a finite chain of
        // errors, never user objects or arbitrary matcher return values.
        const cause=e?.cause
        if(cause instanceof Error && cause!==e && ancestors.length<3 && !ancestors.includes(cause))
            issue.cause=failure(cause,[...ancestors,e])
        return issue
    }
    // TestInfo retains all failures during the test. A very long list
    // of soft errors must still fit the final message to the host.
    function reportErrors(errors){
        if(!errors.length)return []
        const rows=[],encoder=new TextEncoder()
        let left=65536
        for(const error of errors){
            const size=encoder.encode(JSON.stringify(error)).length+1
            if(size>left){
                rows.push({message:String(error.message).slice(0,1024),truncated:true})
                break
            }
            rows.push(error)
            left-=size
        }
        return rows
    }
    // Hooks can acquire fixtures with independent clocks, and a worker
    // fixture can be released by a later test. Always use the active test
    // for the report and preserve the caller's original time allowance.
    const locations=new Map()
    async function timed(budget,label,fn){
        if(budget.timeout===undefined)return fn()
        const info=here(),prior=info.timeout
        signal({event:"slot",label,timeout:budget.timeout})
        info.timeout=budget.timeout
        try{return await fn()}
        finally{
            const elapsed=signal({event:"slotEnd"})
            budget.timeout=info.timeout?Math.max(1,info.timeout-elapsed):0
            info.timeout=prior
        }
    }
    function phase(title,category,location,boxed,budget,part,fn){
        const details={category}
        if(boxed===true)details.group="configuration"
        const label=part?title+" "+part:title
        return timed(budget,label,()=>boxed==="self"?fn():step(title,fn,{location,subtitle:part},details))
    }
    async function step(title,fn,options,details){
        return recordStep(title,fn,options,details)
    }
    // A matcher may throw before returning. Preserve that synchronous
    // boundary, and keep asynchronous operations open until settlement.
    function recordStep(title,fn,options={},details){
        const info=here()
        // A synchronous child can inherit the invocation directly.
        // After suspension use the enclosing step's source range, never
        // the last sibling started by Promise.all. Framework phases own
        // their whole callback even when it lives in a different module.
        const {offset,range,...location}=__chCallLocation(true)
        // Only a user step owns a source range. An assertion and a
        // page action inside it both resolve to that same range.
        const owned=details?undefined:range
        const parent=invoking??Array.from(running).reverse().find(s=>s.phase ||
            (s.range && s.file===location.file && s.range[0]<=offset && offset<s.range[1] &&
             (owned?.[0]!==s.range[0] || owned?.[1]!==s.range[1])))
        const path=[...(parent?.row.titlePath??[]),title]
        const id=String(info.steps.length)
        // Built-in fixture operations may originate entirely inside the
        // runner. Never expose a generated library line as a test location.
        const site=options.location??(offset===undefined?undefined:location)
        const row={id,parentStepId:parent?.row.id,title,titlePath:path,location:site,
            annotations:[],attachments:[],...details}
        // Capture the metadata now so later edits to a parameter object
        // do not change the step between live reporting and blob replay.
        if(options.subtitle!==undefined)row.subtitle=String(options.subtitle)
        if(options.params!==undefined)row.params=JSON.parse(JSON.stringify(options.params))
        const box=parent?.box??(options.box?String(new Error().stack??"").split("\n").slice(1).join("\n"):undefined)
        const phase=details?.category==="fixture" || details?.category==="hook"
        const frame={row,file:location.file,range:owned,phase,box}
        const handle={
            titlePath:path,annotations:row.annotations,
            async attach(name,data){row.attachments.push(publish(info,name,data,id))},
            skip(condition=true,description){
                if(condition){row.annotations.push(annotation("skip",description));throw skipStep}
            }
        }
        const start=Date.now()
        row.startTime=start
        info.steps.push(row)
        // Publish at the boundary, before user code can block. The host
        // can then finish the report even if the VM must be discarded.
        signal({event:"step",timeout:options.timeout??0,row})
        running.add(frame)
        function finish(){
            running.delete(frame)
            row.duration=Date.now()-start
            signal({event:"stepEnd",row})
        }
        function passed(value){
            row.status="passed"
            finish()
            return value
        }
        function failed(e){
            if(e===skipStep||e===skip)row.status="skipped"
            else {
                if(box && e instanceof Error)boxes.set(e,box)
                row.status="failed"
                row.error=failure(e)
            }
            finish()
            if(e!==skipStep)throw e
        }
        const outer=invoking
        let value
        invoking=frame
        try{
            value=fn(handle)
            if(typeof value?.then==="function")return Promise.resolve(value).then(passed,failed)
        }catch(e){return failed(e)}
        finally{invoking=outer}
        return passed(value)
    }
    step.skip=(title,fn,options)=>step(title,s=>s.skip(),options)
    // Describe the public action from a short allowlist. Never copy the
    // transport object, entered values, bodies, scripts or URL credentials.
    const apiTitles={goto:"Navigate",reload:"Reload",open:"Launch browser",attach:"Connect over CDP",
        connect:"Connect to browser","context-new":"Create context","context-close":"Close context",
        "tab-new":"Create page","tab-close":"Close page",close:"Close browser","handle-eval":"Evaluate",
        "handle-wait":"Wait for function",dblclick:"Double click",upload:"Set input files",select:"Select option",
        "go-back":"Go back","go-forward":"Go forward","wait-for-url":"Wait for URL","inner-html":"Get inner HTML",
        "attribute":"Get attribute",drag:"Drag to",resize:"Set viewport size"}
    const getters=new Set(["title","url","content","texts","count","attribute","visible","hidden","checked",
        "editable","disabled","enabled","inner-html","inner-text","text-content","input-value","bounding-box"])
    const setup=new Set(["open","connect","attach","close","context-new","context-close","tab-new","tab-close",
        "launch-server","add-init-script","set-user-agent","set-extra-http-headers","resize"])
    function displayUrl(url){
        if(typeof url!=="string")return
        const path=url.split(/[?#]/,1)[0]
        if(/^(?:https?:)?\/\//i.test(path)){
            try{
                const parsed=new URL(path,"http://localhost")
                return ((path.startsWith("//")?"":parsed.protocol)+"//"+parsed.host+parsed.pathname).slice(0,256)
            }catch{return}
        }
        if(!/^[a-z][\w+.-]*:/i.test(path) && !path.includes("@"))return path.slice(0,256)
    }
    browserDefaults.reportApi=(action,p,invoke,frames)=>{
        if(!current || action.startsWith("api-") || ["event-cursor","events","cdp-events","electron-events",
            "request-metadata","route-answer","binding-answer","expect"].includes(action))return invoke()
        const details={category:"pw:api"}
        if(getters.has(action))details.group="getter"
        else if(setup.has(action))details.group="configuration"
        else if(action.startsWith("route"))details.group="route"
        const options={}
        if(Array.isArray(p.target) && p.target.length && p.target[0].by!=="handle"){
            const locator=__chLocatorText(frames??[],p.target).slice(0,256)
            options.params={locator}
            options.subtitle=locator
        }else if(["goto","tab-new","request","wait-for-url"].includes(action)){
            const url=displayUrl(p.url)
            if(url){
                options.params={url}
                options.subtitle=url.replace(/^https?:\/\//,"")
            }
        }
        let title=apiTitles[action]??(action[0].toUpperCase()+action.slice(1).replace(/-/g," "))
        if(action==="request" && /^(?:GET|HEAD|POST|PUT|PATCH|DELETE|OPTIONS)$/i.test(p.method??""))
            title+=" "+p.method.toUpperCase()
        return recordStep(title,invoke,options,details)
    }
    function create(definitions){
        const test=(...args)=>addCase(definitions,null,...args)
        test._definitions=definitions
        test.extend=fixtures=>{
            locations.set(fixtures,__chCallLocation())
            return create([...definitions,fixtures])
        }
        test.only=(...args)=>addCase(definitions,"only",...args)
        for(const name of ["skip","fixme","fail","slow"]){
            test[name]=(value,...rest)=>{
                if(typeof value==="string" && typeof rest.at(-1)==="function")
                    return addCase(definitions,name,value,...rest)
                return modify(name,value,...rest)
            }
        }
        test.fail.only=(title,...args)=>{
            addCase(definitions,"fail",title,...args)
            cases.at(-1).only=true
        }
        for(const hook of ["beforeAll","beforeEach","afterEach","afterAll"]){
            test[hook]=(...args)=>{
                const fn=args.at(-1)
                if(typeof fn!=="function")throw new TypeError("Expected a hook function")
                collecting()[hook].push({fn,title:args.length>1?args[0]:hook,definitions,location:__chCallLocation()})
            }
        }
        test.use=options=>Object.assign(collecting().use,options)
        test.abort=message=>{here();aborted=new Error(message??"Test aborted");throw aborted}
        test.setTimeout=timeout=>current?current.setTimeout(timeout):configure({timeout})
        return Object.assign(test,{describe:describeRoot,info:here,step,expect:api.expect})
    }
    function metadata(item){
        const row={id:item.id,path:item.path,location:item.location,only:!!item.only,tags:[],annotations:[]}
        // A test lists its own locks first, then those of the nearest
        // enclosing groups. The scheduler separately locks the entire
        // unit of execution, including any other tests in the same file.
        row.locks=Array.from(new Set([...item.locks,...item.groups.slice().reverse().flatMap(g=>g.locks)]))
        // Record explicit suite modes separately. An inner "default"
        // deliberately overrides an outer parallel suite.
        row.modes=item.groups.filter((g,i)=>i===0||g.title).map(g=>g.mode??null)
        for(const entry of [...item.groups,item]){
            if(entry.kind==="only")row.only=true
            if(["skip","fixme"].includes(entry.kind))row.skip=entry.kind
            row.tags.push(...(entry.title.match(/(?:^|\s)@\S+/g)??[]).map(s=>s.trim()),...list(entry.details.tag))
            row.annotations.push(...list(entry.details.annotation))
            if(entry.mode!==undefined){row.mode=entry.mode;row.suite=entry.id??0}
            if(entry.retries!==undefined)row.retries=portable(entry.retries)
            if(entry.timeout!==undefined)row.timeout=entry.timeout
            for(const m of entry.modifiers??[])if(m.condition===true && ["skip","fixme"].includes(m.name)){
                row.skip=m.name
                if(m.description!==undefined)row.annotations.push(annotation(m.name,m.description))
            }
        }
        for(const tag of row.tags)if(typeof tag!=="string"||!tag.startsWith("@"))throw new Error("Test tags must start with @")
        return row
    }
    function publish(info,name,options,stepId){
        const {body,path,contentType}=options??{}
        const attachment=signal({event:"attach",name,path,contentType,stepId,
            text:typeof body==="string"?body:undefined,
            base64:body instanceof Uint8Array?__chBase64(body):undefined})
        info.attachments.push(attachment)
        return attachment
    }
    function makeInfo(item,options){
        const config=__chFullConfig(options.config)
        const project=config.projects.find(p=>p.name===options.project)
        const info={...options,project,fn:item.fn,status:"passed",expectedStatus:options.skip?"skipped":options.expectedStatus??"passed",errors:[],steps:[],attachments:[],
            snapshotSuffix:"",duration:0}
        const start=Date.now()
        info.setTimeout=ms=>{
            if(!Number.isSafeInteger(ms)||ms<0)throw new Error("Expected a nonnegative timeout in milliseconds")
            signal({event:"timeout",timeout:ms})
            info.timeout=ms
        }
        for(const key of ["skip","fixme","slow","fail"])info[key]=(...v)=>modify(key,...v)
        // An explicit step attachment belongs directly to its step.
        // TestInfo.attach owns a separate, visible attachment operation.
        info.attach=(name,options)=>step("Attach "+JSON.stringify(name),
            handle=>handle.attach(name,options),{},{category:"test.attach"})
        info._assert=(title,fn)=>recordStep(title,fn,{},{category:"expect"})
        // Capture the assertion identity before a screenshot suspends.
        // Concurrent matchers can resume in a different order.
        info._assertionId=()=>invoking?.row.category==="expect"?invoking.row.id:undefined
        info.outputPath=(...parts)=>signal({event:"outputPath",parts})
        info.snapshotPath=(...parts)=>{
            const options=typeof parts.at(-1)==="object"?parts.pop():{}
            // Preview the next anonymous matcher without consuming its
            // counter. The host applies the same templates to both paths.
            const kind=options.kind??"snapshot"
            if(!["snapshot","screenshot","aria"].includes(kind))throw Error("Unknown snapshot kind")
            if(!parts.length){
                const image=info.project.expect?.toHaveScreenshot?.type==="webp"?".webp":".png"
                const ext=kind==="aria"?".aria.yml":kind==="screenshot"?image:".txt"
                parts.push(info._snapshotName+"-"+((info._snapshotIndex??0)+1)+ext)
            }
            return signal({event:"snapshotPath",parts,suffix:info.snapshotSuffix,kind})
        }
        info._record=e=>{
            if(e===skip){if(!info.errors.length)info.status="skipped";return}
            const err=failure(e)
            info.error??=err
            info.errors.push(err)
            if(info.status!=="timedOut")info.status="failed"
        }
        info._elapsed=()=>{info.duration=Date.now()-start}
        return info
    }

    async function run(){
        active=true
        const worker=__chFixtures(api,signal,browserDefaults,phase,locations)
        if(args.collect){
            for(const item of cases){
                try{worker.scope(item)}
                catch(error){
                    // An exception in the library has a generated line
                    // number. Attribute discovery failures to the test
                    // declaration in the original module instead.
                    signal({event:"discoveryError",location:item.location,message:String(error?.message??error)})
                }
            }
            for(let i=0;i<cases.length;i+=32)signal({event:"collect",cases:cases.slice(i,i+32).map(metadata)})
            return cases.length
        }
        const selected=args.ids.map(id=>cases[id])
        for(let index=0;index<selected.length;index++){
            const item=selected[index]
            if(!item)throw new Error("The test list changed between collection and execution")
            const info=current=makeInfo(item,signal({event:"begin",id:item.id,path:item.path}))
            api.expect._test(info)
            aborted=undefined
            const scope=worker.scope(item,info)
            const entered=[]
            let blocked
            async function hooks(suite,name,cleanup){
                const all=name.endsWith("All")
                let first
                // A condition that needs only worker fixtures runs once
                // in this suite. Conditions that read a per-test value
                // run in the same scope as the test's beforeEach hooks.
                const queued=name.startsWith("before")?suite.modifiers
                    .filter(m=>typeof m.condition==="function" && scope.workerOnly(m.condition)===all)
                    .map(m=>({fn:m.condition,title:m.name+" modifier",modifier:m,location:m.location})):[]
                queued.push(...suite[name])
                for(const hook of queued){
                    const budget={timeout:all?info.project.timeout:undefined}
                    const invoke=async()=>{
                        const local=all?worker.scope(item,info,name):scope
                        try{
                            if(all)await local.auto()
                            const result=await local.invoke(hook.fn,hook.definitions)
                            if(hook.modifier)modify(hook.modifier.name,!!result,hook.modifier.description)
                        }finally{
                            if(all)await local.close()
                        }
                    }
                    try{await phase(hook.title,"hook",hook.location,false,budget,undefined,invoke)}
                    catch(e){
                        if(cleanup)info._record(e)
                        else first??={error:e}
                        if(e===skip)break
                    }
                }
                if(first)throw first.error
            }
            try{
                // The worker may have started on an earlier runnable
                // case in this same file. Honor reporter decisions before
                // any auto fixtures or hooks run for this case.
                if(info.expectedStatus==="skipped")throw skip
                scope.prepare()
                for(const suite of item.groups)if(["skip","fixme"].includes(suite.kind))modify(suite.kind)
                if(item.kind && item.kind!=="only")modify(item.kind)
                for(const suite of item.groups){
                    for(const m of suite.modifiers)if(typeof m.condition!=="function")
                        modify(m.name,m.condition,m.description)
                    // Carry beforeAll annotations forward only while this
                    // worker owns the suite. Never repeat user callbacks
                    // merely to recover the modifier on the next test.
                    if(stages.includes(suite))for(const mark of suite.extra){
                        info.annotations.push(mark)
                        if(mark.type==="slow")info.setTimeout(info.timeout*3)
                        if(mark.type==="fail")info.expectedStatus="failed"
                        if(mark.type==="skip" || mark.type==="fixme"){info.expectedStatus="skipped";throw skip}
                    }
                }
                await scope.auto(true)
                for(const suite of item.groups){
                    if(stages.includes(suite))continue
                    stages.push(suite)
                    const previous=new Set(info.annotations)
                    try{await hooks(suite,"beforeAll",false)}
                    catch(error){
                        if(error!==skip){
                            // Only the remaining selected cases in this
                            // suite depend on the failed initialization.
                            let end=index+1
                            while(end<selected.length && selected[end].groups.includes(suite))end++
                            blocked=end-index-1
                        }
                        throw error
                    }finally{
                        suite.extra=info.annotations.filter(a=>!previous.has(a))
                    }
                }
                const body=async()=>{
                    await scope.auto()
                    for(const suite of item.groups){
                        entered.push(suite)
                        await hooks(suite,"beforeEach",false)
                    }
                    await scope.invoke(item.fn)
                }
                // Register before calling the test so its first browser
                // operation also has a cancellation boundary. Rust retires
                // all pending timers and replies before notifying cleanup.
                const watch=signal({event:"watchBody"})
                try{
                    const timeout=await Promise.race([watch,body()])
                    if(timeout){
                        signal({event:"cleanupBody"})
                        running.clear()
                        invoking=undefined
                        info._record(new Error(timeout.message))
                        info.status="timedOut"
                    }
                }finally{
                    if(info.status!=="timedOut"){
                        signal({event:"unwatchBody"})
                        await watch
                    }
                }
            }catch(e){info._record(e)}
            if(aborted && !info.errors.length)info._record(aborted)
            info._elapsed()
            // Keep the test, all its fixtures and their lexical state
            // alive until the host finishes inspecting this exact page.
            // IDE checkpoints also work for tests without a browser fixture.
            if(info._editorPause==="end" || (info._editorPause==="error" && info.errors.length)){
                signal({event:"checkpoint",errors:reportErrors(info.errors)})
            }
            if(info._checkpoint && (info._checkpoint==="seed"?info.status==="passed":info.status==="failed")){
                try{
                    const page=await scope.page()
                    if(page && !page.isClosed()){
                        const browser=page.context().browser()
                        signal({event:"checkpoint",errors:reportErrors(info.errors),page:{
                            session:browser.name,browserId:browser.id(),tab:page.id()
                        }})
                    }else if(info._checkpoint==="seed")throw new Error("The seed test must leave its page fixture open")
                }catch(e){if(info._checkpoint==="seed")info._record(e)}
            }
            // Cleanup receives a fresh allowance even when the body
            // consumed almost all of its own timeout. Zero is unlimited.
            const allowance=info.timeout && info.project.timeout?Math.max(info.timeout,info.project.timeout):0
            signal({event:"slot",label:"Test cleanup",timeout:allowance})
            for(const suite of entered.reverse())await hooks(suite,"afterEach",true)
            try{api.expect._finish(true)}catch(e){info._record(e)}
            // Prefer the receiver at the time of a failed assertion.
            // Otherwise ask the existing page for a bounded fallback
            // before teardown. Never start a fixture just for a report.
            let pageSnapshot
            if(info.errors.length && !info.errors.some(e=>e.errorContext)){
                try{
                    const page=await scope.page()
                    if(page && !page.isClosed())
                        pageSnapshot=(await page.ariaSnapshot({timeout:300,_expect:true})).slice(0,8192)
                }catch{}
            }
            await scope.close()
            const unexpected=()=>info.status!=="skipped" && info.status!==info.expectedStatus
            const next=selected[index+1]
            // A failure retires the worker. Unwind nested suites before
            // the next attempt gets a new interpreter and browser.
            while(stages.length && (unexpected()||!next?.groups.includes(stages.at(-1))))
                await hooks(stages.pop(),"afterAll",true)
            if(!next||unexpected())await worker.close(info)
            signal({event:"slotEnd"})
            try{api.expect._finish(true)}catch(e){info._record(e)}
            info._elapsed()
            const {status,expectedStatus,errors,attachments,annotations}=info
            current=undefined
            signal({event:"end",status,expectedStatus,errors:reportErrors(errors),attachments,annotations,_pageSnapshot:pageSnapshot,_blocked:blocked})
            if(unexpected())break
        }
        return null
    }
    // RegExp instances do not survive the JSON bridge by themselves.
    // Configuration and nested describe options share one encoding.
    const portable=value=>JSON.parse(JSON.stringify(value,(_,v)=>v instanceof RegExp?{$regex:v.source,flags:v.flags}:v))
    function defineConfig(...parts){
        let result=parts.shift()??{}
        for(const part of parts){
            // Later settings replace the same key. Named projects
            // retain their original order and their inherited fixtures.
            const merged={...result,...part,use:{...result.use,...part.use},
                expect:{...result.expect,...part.expect},build:{...result.build,...part.build}}
            if(result.webServer || part.webServer)
                merged.webServer=[...list(result.webServer),...list(part.webServer)]
            if(result.projects && part.projects){
                const projects=new Map(result.projects.map(row=>[row.name,row]))
                for(const row of part.projects){
                    const base=projects.get(row.name)
                    projects.set(row.name,base?{...base,...row,use:{...base.use,...row.use}}:row)
                }
                merged.projects=Array.from(projects.values())
            }
            result=merged
        }
        return portable(result)
    }
    // Preserve stdout as structured test data. CLI stdout itself
    // contains the single machine-readable result of the invocation.
    function output(stream){
        return (...values)=>{
            if(!current)return
            const text=values.map(v=>{
                if(v===null||typeof v!=="object")return String(v)
                try{return JSON.stringify(v)}catch{return String(v)}
            }).join(" ")+"\n"
            signal({event:"stdio",stream,text})
        }
    }
    const log=output("stdout"),error=output("stderr")
    const console={log,info:log,debug:log,warn:error,error}
    const test=create([])
    return {...api,test,console,defineConfig,run,mergeTests:(...tests)=>create(Array.from(new Set(tests.flatMap(t=>t._definitions)))),
        mergeExpects:(...checks)=>checks.reduce((base,item)=>base.extend(item._matchers??{}),api.expect)}
}
