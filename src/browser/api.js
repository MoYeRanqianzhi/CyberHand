// Script handles contain data and a single host function. They do not
// carry a debugger socket or any authority over a sibling's browser.
// Capture the ID returned by the first operation on a session or a tab
// so later selections cannot silently redirect an existing handle.
function __browserAPI(host,delay=__chDelay,defaults={}) {
    const errors={TimeoutError:class TimeoutError extends Error {
        constructor(message){super(message);this.name="TimeoutError"}
    }}
    const checkSignal=__chCheckSignal
    const listeners=__chEventLoop()
    defaults.finishListeners=listeners.finish
    // A pending navigation can depend on the next action in Promise.all.
    // Give the interpreter control while the browser waits for events.
    const navigationActions=["goto","reload","go-back","go-forward","set-content","wait-for-url","wait-for-load-state","wait-for-network-idle"]
    const list = value => Array.isArray(value) ? value : [value]
    // Only the paths branch requests access to host files. An empty
    // array clears the input and requires no workspace authorization.
    function fileArgs(input){
        const files=list(input)
        if(!files.length)return {}
        if(files.every(item=>typeof item==="string"))return {files}
        return {payloads:files.map(item=>{
            if(!(item?.buffer instanceof Uint8Array))throw new TypeError("Expected a file with Uint8Array bytes")
            return {name:item.name,mimeType:item.mimeType,base64:__chBase64(item.buffer),lastModified:item.lastModified}
        })}
    }
    const pattern = value => value instanceof RegExp ? {regex:value.source, flags:value.flags} : value
    const source = fn => typeof fn === "function" ? fn.toString() : String(fn)
    const attachHandles=__chHandles()
    // Keep enumeration cheap and return the same local descriptor on
    // repeated reads. A workflow may customize its own nested viewport.
    const devices={}
    for(const key of __chDeviceNames){
        let descriptor
        Object.defineProperty(devices,key,{enumerable:true,configurable:true,
            get:()=>descriptor??=__chDevice(key),set:value=>{descriptor=value}})
    }
    // Each run and workflow has its own selector configuration. A
    // retained locator keeps the attribute it was constructed with.
    let testIdAttribute="data-testid"
    const registered=new Map()
    const selectors={
        async register(name,factory,{contentScript=false}={}){
            if(typeof name!=="string" || !/^[a-zA-Z0-9_-]+$/.test(name))
                throw new TypeError("Invalid selector engine name")
            if(registered.has(name) || ["css","text","xpath","id","role","nth","visible","data-testid","data-test-id",
                "data-test","aria-ref","aria-template","zs","_react","_vue"].includes(name))
                throw new Error("Selector engine already registered or reserved: "+name)
            let code
            if(typeof factory==="function" || typeof factory==="string")code=source(factory)
            else if(factory?.path!==undefined){
                if(factory.content!==undefined)throw new TypeError("Choose a selector script path or content")
                const row=await host({action:"selector-source",filename:factory.path})
                code=row.result
            }else code=factory?.content
            if(typeof code!=="string" || !code.trim())throw new TypeError("Expected a selector factory")
            if(registered.has(name))throw new Error("Selector engine already registered: "+name)
            registered.set(name,{code,contentScript:!!contentScript})
        },
        setTestIdAttribute(name){
            const names=typeof name==="string"?name.split(",").map(v=>v.trim()):[]
            if(!names.length || names.some(n=>!n || /[\s"'<>/=]/.test(n)))
                throw new TypeError("Expected a test ID attribute name")
            testIdAttribute=names.join(",")
        }
    }
    // Resolve factories only for registered steps. Never infer code from
    // a selector string, DOM property or serialized locator supplied by a page.
    function withEngines(options){
        if(!registered.size)return
        const paths=[options.target,options.to,...(options.frames||[]),...(options.toFrames||[])]
        if(options.action==="screenshot")
            for(const mask of options.mask||[])paths.push(mask.target,...(mask.frames||[]))
        const used=new Map()
        for(const path of paths){
            if(!Array.isArray(path))continue
            for(const step of path){
                if(step.by==="custom"){
                    if(!registered.has(step.engine))throw new Error("Unregistered selector engine")
                    used.set(step.engine,registered.get(step.engine))
                }else if(["and","or","within"].includes(step.by))paths.push(step.value)
                else if(step.by==="filter")paths.push(step.value.has,step.value.hasNot)
            }
        }
        if(used.size){
            options._selectorEngines=Object.fromEntries(used)
            options._handles=true
        }
    }
    function pageError(data) {
        // Protocol descriptions may include a thrown object's type,
        // an "Uncaught" prefix and a stack. Preserve the stack separately
        // so message comparisons see the same text as a local Error.
        const description=String(data.text).replace(/^Uncaught(?: \(in promise\))? /,"")
        const first=description.split(/\n\s+at /)[0]
        const match=/^([\w.]*Error): (.*)$/s.exec(first)
        const error=new Error(match?match[2]:first)
        if(match)error.name=match[1]
        error.stack=description
        return error
    }
    // Normalize dates in the interpreter before JSON transfer. Durations
    // keep their type because "08" is eight seconds and 8 is milliseconds.
    function clock(run) {
        const time=value=>{
            const millis=value instanceof Date ? value.getTime() :
                typeof value==="string" ? Date.parse(value) : value
            if(!Number.isFinite(millis))throw new Error("Invalid date: "+String(value))
            return Math.trunc(millis)
        }
        const ticks=value=>{
            if(typeof value!=="string" && (!Number.isFinite(value)||value<0))
                throw new Error("Invalid ticks: "+String(value))
            return value
        }
        return {
            async install(opts={}){await run("clock-install",opts.time===undefined?{}:{time:time(opts.time)})},
            async setFixedTime(value){await run("clock-set-fixed-time",{time:time(value)})},
            async setSystemTime(value){await run("clock-set-system-time",{time:time(value)})},
            async pauseAt(value){await run("clock-pause-at",{time:time(value)})},
            async resume(){await run("clock-resume",{})},
            async runFor(value){await run("clock-run-for",{ticks:ticks(value)})},
            async fastForward(value){await run("clock-fast-forward",{ticks:ticks(value)})},
            status:()=>run("clock-status",{}),
            async reset(){await run("clock-reset",{})}
        }
    }
    // Logger methods are local callbacks. Never serialize them, their
    // closure state, operation arguments or response bodies to a transport.
    function sink(logger){
        if(logger!=null && (typeof logger.isEnabled!=="function" || typeof logger.log!=="function"))
            throw new TypeError("Expected a logger with isEnabled and log methods")
        return logger
    }
    async function logged(logger,name,invoke){
        function write(message){
            if(logger.isEnabled("api","info"))logger.log("api","info",message,[],{color:"cyan"})
        }
        write("=> "+name+" started")
        let result
        try{result=await invoke()}
        catch(error){write("<= "+name+" failed");throw error}
        write("<= "+name+" succeeded")
        return result
    }
    function operationName(action,p){
        if(action==="open")return p.electron?"electron.launch":p.profileKey!==undefined?"browserType.launchPersistentContext":"browserType.launch"
        if(action==="attach")return "browserType.connectOverCDP"
        if(action==="connect")return "browserType.connect"
        if(action==="context-new")return "browser.newContext"
        if(action==="context-close")return "browserContext.close"
        if(action==="tab-new")return "browserContext.newPage"
        if(action==="tab-close")return "page.close"
        if(action==="close" || action==="detach")return "browser.close"
        const scope=p.contextWide?"browserContext":p.target && !p._selectorQuery?"locator":p.frameId || p.frames?.length?"frame":p.frames?"page":"browser"
        const names={"handle-eval":p.remote?"evaluateHandle":"evaluate","handle-wait":"waitForFunction",
            "wait-for-url":"waitForURL","inner-html":"innerHTML","aria-snapshot-json":"ariaSnapshotJSON",
            "attribute":"getAttribute",select:"selectOption",upload:"setInputFiles",drag:"dragTo",
            visible:"isVisible",hidden:"isHidden",checked:"isChecked",enabled:"isEnabled",disabled:"isDisabled",
            editable:"isEditable",scroll:"scrollIntoViewIfNeeded",dispatch:"dispatchEvent"}
        return scope+"."+(names[action]??action.replace(/-([a-z])/g,(_,c)=>c.toUpperCase()))
    }
    const sessions = new Map()
    // A previous invocation may still own an unnamed context or browser,
    // even after a script error. Leave its state available by explicit name.
    let serial = 0
    const autoName = type => type+"-"+__chRun+"-"+(++serial)

    function session(name) {
        if (sessions.has(name)) return sessions.get(name)
        let id, timeout, navigationTimeout, selected, initial,baseURL, userAgent, product, family, connected=false
        let channel=false,applicationEvents,transport,logger,eventCursor=0
        const submit=options=>listeners.request(transport?transport.submit(options):host(options))
        async function disconnected(){
            connected=false
            await cdp.close()
            sessions.delete(name)
            for(const ctx of Array.from(contexts.values()))await ctx._didClose()
            for (const state of pages.values())retire(state)
            await browserEvents.emit("disconnected",api)
        }
        const pages = new Map()
        // A delayed context event may refer to a page whose close has
        // already returned. Reuse its handle without resurrecting it.
        const closedPages=new Map()
        function retire(state){
            if(state.closed)return
            state.page._events.cancel(state.closeReason)
            state.releaseCallbacks()
            state.owner=contexts.get(state.ctx)
            state.closed=true
            if(selected===state.tab)selected=undefined
            pages.delete(state.tab)
            if(closedPages.size>=128)closedPages.delete(closedPages.keys().next().value)
            closedPages.set(state.tab,state)
        }
        const contexts = new Map()
        let reusable
        const handlers = new Map()
        let usedHandles=false
        const nativeContexts = new Map()
        const cdp=__chCDP(send,()=>timeout,delay,errors)
        async function retireSockets(){
            for(const handler of handlers.values())if(handler.retire)await handler.retire()
        }
        async function dispatchDialog(item){
            const page=bind(item.tab).page
            const context=page.context()
            const dialog=page._decode({event:"dialog",data:item.dialog})
            // A native close can report its dialog either before the
            // command acknowledgement or in the subsequent event batch.
            if(dialog._dispatched)return
            dialog._dispatched=true
            const handled=page._events.wantsDialog() || context._events.wantsDialog()
            await context._events.emit("dialog",dialog)
            await page._events.emit("dialog",dialog)
            if(!handled && !dialog._observed && !dialog._answer){
                if(dialog.type()==="beforeunload")await dialog.accept()
                else await dialog.dismiss()
            }
            if(dialog._answer)await dialog._answer
        }
        function send(action,params={},overlays,signal,debuggerEvents){
            // Page and context methods report before their first await,
            // while the test's source location is still on the stack.
            // Only direct session operations need a boundary here.
            if(defaults.reportApi && ["open","close","connect","attach","detach","context-new","context-close","tab-new","bind","unbind"].includes(action))
                return defaults.reportApi(action,params,()=>submitLogged(action,params,overlays,signal,debuggerEvents))
            return submitLogged(action,params,overlays,signal,debuggerEvents)
        }
        function submitLogged(action,params,overlays,signal,debuggerEvents){
            const key=action==="context-close"?params.name:params.context || pages.get(params.tab)?.ctx
            const local=action==="context-close" || action==="tab-new" || params.contextWide || params.frames
                ?contexts.get(key)?._options.logger??logger:logger
            if(!local || ["event-cursor","events","cdp-events","electron-events","request-metadata"].includes(action))
                return dispatch(action,params,overlays,signal,debuggerEvents)
            return logged(local,operationName(action,params),()=>dispatch(action,params,overlays,signal,debuggerEvents))
        }
        async function dispatch(action, params, overlays, signal, debuggerEvents) {
            // This bridge resumes suspended gestures. A raw tools.browser
            // invocation has no continuation loop and needs one final reply.
            const options = {...params, action, _realms:true, _yieldInput:true}
            // Keep synchronous pages(), isClosed() and opener() in step
            // with script-created windows. Journal reads have their own
            // cursor and must deliver pending events before retiring a tab.
            if((params.frames || params.contextWide || action==="tab-new") &&
                action!=="events" && action!=="event-cursor")options._pagesSince=eventCursor
            withEngines(options)
            if(debuggerEvents){
                options._cooperative=true
                options._callbacks=true
                options._debugger=true
            }
            if(navigationActions.includes(action) || ["handle-eval","handle-wait","handle-property","handle-json","pick-locator","add-script","add-style","wait-for-timeout","wait-for","handle-node"].includes(action) || signal)options._cooperative=true
            if(action.startsWith("handle-") || action==="add-script" || action==="add-style" || options._console)usedHandles=true
            if(usedHandles)options._handles=true
            if(handlers.size || options._dialogs || action==="cdp-send" || action==="pick-locator" || signal)options._callbacks=true
            if(cdp.active() && !action.startsWith("cdp-"))options._cdp=true
            if (name !== undefined) options.session = name
            if (id && !["open","attach","connect"].includes(action)) options.browserId = id
            const limit = navigationActions.includes(action)
                ? navigationTimeout ?? timeout : timeout
            if (limit !== undefined && options.timeout === undefined) options.timeout = limit
            const check=overlays?.prepare(action,options)
            if(check){
                await check()
                if(overlays.active()){
                    options._callbacks=true
                    options._locatorChecks=true
                }
            }
            let row
            try {
                row = await submit(options)
                while(row.continuation){
                    if(row.browserId)id=row.browserId
                    const resume={continuation:row.continuation,browserId:id}
                    if(name!==undefined)resume.session=name
                    // A callback may serve an unrelated request in this
                    // run. Answer it before abandoning a timer handoff.
                    if(signal?.aborted && !row.callback){
                        await submit({...resume,action:"abandon-operation"})
                        checkSignal(signal)
                    }
                    if(cdp.active() || debuggerEvents){
                        try{
                            if(cdp.active())await cdp.drain()
                            if(debuggerEvents)await debuggerEvents.drain()
                        }catch(error){
                            await submit({...resume,action:"abandon-operation"})
                            throw error
                        }
                    }
                    if(row.locatorCheck){
                        try{await check()}catch(error){
                            await submit({...resume,action:"abandon-operation"})
                            throw error
                        }
                        row=await submit({...resume,action:"resume-operation",_locatorChecks:overlays.active()})
                        continue
                    }
                    if(!row.callback){
                        row=await submit({...resume,action:"resume-operation"})
                        continue
                    }
                    try{
                        if(row.callback.kind==="dialog")await dispatchDialog(row.callback)
                        else{
                            const handler=handlers.get(row.callback.handler)
                            if(handler)await handler.invoke(row.callback)
                            else if(row.callback.kind==="route"){
                                // Unregistration can overtake a ticket that
                                // was already queued for this interpreter.
                                await send("route-answer",{tab:row.callback.tab,ticket:row.callback.ticket,decision:"fallback",options:{}})
                            }else throw new Error("The browser callback is no longer active")
                        }
                    }catch(error){
                        await submit({...resume,action:"abandon-operation"})
                        handlers.clear()
                        throw error
                    }
                    row=await submit({...resume,action:"resume-operation"})
                }
            }
            catch (error) {
                checkSignal(signal)
                const message=error.error || error.message || String(error)
                if((navigationActions.includes(action) || options.target || ["handle-wait","handle-node","wait-for","screenshot","pdf"].includes(action))
                    && /timed out|timeout .* exceeded|deadline has elapsed/i.test(message))
                    throw new errors.TimeoutError(message)
                throw new Error(message)
            }
            if (row.browserId) id = row.browserId
            if (row.baseURL)baseURL=row.baseURL
            if (action === "close" || action === "detach" || (action==="electron-events" && row.result.closed)) {
                try{await transport?.dispose()}finally{await disconnected()}
            }
            const refresh=["open","attach","connect","info","tab-list"].includes(action)
            const meta=refresh?row.result:row.browserInfo
            if(meta && action!=="close" && action!=="detach"){
                if((row.transport??meta.transport)==="playwright")channel=true
                selected=meta.selected??row.selected
                userAgent=meta.userAgent
                product=meta.product??row.product
                family=meta.engine
                connected=true
            }
            const update=row.eventCursor>eventCursor
            if(update)eventCursor=row.eventCursor
            const inventory=refresh?row.result:update?row.pageList:undefined
            if (inventory) {
                // A connected browser can start with zero contexts. On a
                // shared endpoint only the host's default has no name.
                for (const key of Object.keys(inventory.contexts || {})) {
                    const local=key || undefined
                    nativeContexts.set(inventory.contexts[key],local)
                    if(channel)context(local)
                }
                for(const [name,workers] of Object.entries(row.serviceWorkers??{})){
                    const key=name || undefined
                    if(workers.length || contexts.has(key))context(key)._services.update({workers})
                }
                if(inventory.reusableContext!==undefined)
                    reusable=inventory.reusableContext===null?undefined:context(inventory.reusableContext)
                const current = inventory.tabs
                for (const [key, state] of pages) {
                    if (!current.some(t => t.id === key))retire(state)
                }
                for (const tab of current) {
                    const state = bind(tab.id,nativeContexts.get(tab.context))
                    state.ctx=nativeContexts.get(tab.context)
                    state.url = tab.url
                    state.opener = tab.opener
                }
            }
            if(row.realms)pages.get(row.realms.tab)?.tree.update(row.realms)
            if(row.recordVideo && pages.has(row.tab))pages.get(row.tab).recordVideo=true
            if(action!=="cdp-events" && cdp.active())await cdp.drain()
            if(handlers.size)await retireSockets()
            return row
        }
        function bind(tab,ctx) {
            if(tab===undefined && selected)tab=selected
            if (tab && pages.has(tab)) return pages.get(tab)
            if(initial && !initial.tab && (!tab || tab===selected)){
                if(tab){initial.tab=tab;initial.ctx=ctx;pages.set(tab,initial)}
                return initial
            }
            const state = {tab,ctx,closed:false,untilClose:new Set()}
            // Rust revokes evaluation bindings on a new document even
            // while the interpreter is idle. Drop our closures with the
            // corresponding frame update and keep init callbacks intact.
            state.callbacks=new Map()
            state.releaseCallbacks=()=>{
                for(const item of state.callbacks.values())if(item.id)handlers.delete(item.id)
                state.callbacks.clear()
            }
            state.overlays=__chLocatorHandlers(state,delay)
            if(!tab)initial=state
            if (tab) pages.set(tab,state)
            state.tree=__chRealms(state,makePage,attachHandles,()=>context(state.ctx)._services)
            state.page = makePage(state,[])
            return state
        }
        function routing(owner,raw,init=raw) {
            async function expose(name,fn,source,operation="expose-binding",options={}){
                if(typeof fn!=="function")throw new TypeError("Expected a callback")
                const {identifier,callbackName,channelSocket}=await raw(operation,{name,...options})
                handlers.set(identifier,{retire:operation==="route-websocket"?fn.retire:null,invoke:async item=>{
                    if(channelSocket){
                        const channelPost=command=>raw("socket-action",{identifier,socket:item.socket.id,command})
                        const decision=await fn({channelPost},item.socket)
                        await raw("socket-answer",{identifier,ticket:item.ticket,decision})
                        return
                    }
                    const state=bind(item.tab,nativeContexts.get(item.context))
                    state.tree.update(item.realms)
                    const frame=state.tree.get(item.frame)
                    const answer={ticket:item.ticket}
                    try{
                        if(!frame)throw new Error("The calling frame detached")
                        const args=attachHandles.decode(item.args)
                        if(!Array.isArray(args))throw new TypeError("Expected a binding argument list")
                        const info={context:state.page.context(),page:state.page,frame}
                        if(operation==="route-websocket")info.registration=identifier
                        const result=source?await fn(info,...args):await fn(...args)
                        const packed=attachHandles.pack(result)
                        if(packed.handles.length)throw new TypeError("Return a value from an exposed function")
                        answer.arg=packed.arg
                    }catch(error){answer.error=String(error?.message??error)}
                    await raw("binding-answer",answer)
                }})
                let disposal
                const result={dispose:()=>disposal??=raw(channelSocket?"unroute-websocket":"remove-init-script",{identifier}).then(()=>{handlers.delete(identifier)})}
                if(callbackName)return {...result,callbackName,identifier}
                return __chDisposable(result)
            }
            owner.addInitScript=async(fn,arg,options={})=>{
                const callbacks=options.exposeFunctions?new Map():undefined
                let input
                if(typeof fn==="function"){
                    const value=attachHandles.pack(arg,callbacks)
                    if(value.handles.length)throw new TypeError("Initialization scripts cannot reference document handles")
                    input={code:source(fn),initArgument:value.arg,runScoped:!!callbacks?.size}
                }else{
                    if(callbacks)throw new TypeError("Passing callbacks requires an initialization function")
                    input=fn?.path===undefined?{code:fn.content??String(fn)}:{filename:fn.path}
                }
                const registered=[]
                async function cleanup(){
                    for(const item of registered)await item.dispose()
                }
                try{
                    if(callbacks)for(const [callback,row] of callbacks){
                        const item=await expose(undefined,callback,false,"expose-binding",{noGlobal:true})
                        registered.push(item)
                        row.push(item.callbackName)
                    }
                    const {identifier}=await init("add-init-script",input)
                    let removal
                    return __chDisposable({dispose:()=>removal??=init("remove-init-script",{identifier}).then(cleanup)})
                }catch(error){
                    await cleanup()
                    throw error
                }
            }
            owner.exposeBinding=(name,fn)=>expose(name,fn,true)
            owner.exposeFunction=(name,fn)=>expose(name,fn,false)
            owner.routeWebSocket=(match,fn)=>{
                const base=(owner._options??owner.context()._options).baseURL??baseURL
                return expose(undefined,__chSocketRule(match,fn,base),true,"route-websocket")
            }
            const urlPredicate=match=>match instanceof URLPattern?url=>match.test(url.href)
                :typeof match==="function"?match:null
            owner.routeFromHAR=async(har,opts={})=>{
                const {url,update,updateMode,updateContent,...options}=opts
                const check=urlPredicate(url)
                const predicate=!!check
                const filter=predicate?"**/*":pattern(url)
                let id
                if(update){
                    const ctx=owner._options?owner:owner.context()
                    if(updateContent!==undefined && !["attach","embed"].includes(updateContent))throw new Error("Expected embed or attach")
                    const capture=await ctx._startHar(har,{urlFilter:filter,mode:updateMode??"minimal",content:updateContent??"attach",handler:predicate},"update",raw)
                    id=capture.route
                }else{
                    if(filter!==undefined)options.pattern=filter
                    options.handler=predicate
                    const rule=await raw("route-from-har",typeof har==="string"?{...options,filename:har}:{...options,har})
                    id=rule.id
                }
                if(predicate)registerRoute(id,url,undefined,async(item,entry)=>{
                    const accept=await check(new URL(item.request.url))
                    if(entry.removed)return skip(item)
                    await raw("route-answer",{ticket:item.ticket,decision:accept?"har-accept":"har-skip"})
                })
            }
            // Removing a rule stops new matches immediately. An invocation
            // already holding a Rust ticket can still answer it. Track each
            // invocation separately, including overlapping calls on a context.
            const skip=item=>raw("route-answer",{ticket:item.ticket,decision:"fallback",options:{}})
            function registerRoute(id,match,fn,invoke){
                const entry={match,fn,owner,running:new Set(),invoke:async item=>{
                    if(entry.removed)return skip(item)
                    let finish
                    const pending=new Promise(resolve=>{finish=resolve})
                    entry.running.add(pending)
                    try{await invoke(item,entry)}
                    catch(error){
                        if(!entry.ignoreErrors)throw error
                        // A failed HAR predicate or a closed page may no
                        // longer have an active ticket at this point.
                        if(!fn)try{await skip(item)}catch{}
                    }finally{entry.running.delete(pending);finish()}
                }}
                handlers.set(id,entry)
            }
            owner.route=async(match,fn,opts={})=>{
                if(typeof fn!=="function")throw new TypeError("Expected a route handler")
                const check=urlPredicate(match)
                const rule=await raw("route",{...opts,pattern:check?"**/*":pattern(match),handler:true,urlPredicate:!!check})
                registerRoute(rule.id,match,fn,async(item,entry)=>{
                    const source=item.serviceWorker?owner._services.source(item.serviceWorker):pages.get(item.tab)?.page??owner
                    const req=__chTraffic(source,raw,true)(item.request).request
                    const answer=(decision,options)=>raw("route-answer",{ticket:item.ticket,decision,options})
                    const accept=check?async url=>await check(url) && !entry.removed && await answer("claim"):null
                    return __chRoute(fn,req,answer,accept,entry)
                })
                // A handle owns only this registration. A later route
                // can reuse both the predicate and the callback.
                let disposal
                const remove=async()=>{
                    const entry=handlers.get(rule.id)
                    if(!entry)return
                    entry.removed=true
                    try{
                        if(!owner.isClosed())await raw("unroute",{id:rule.id})
                        handlers.delete(rule.id)
                    }catch(error){entry.removed=false;throw error}
                }
                return __chDisposable({dispose:()=>disposal??=remove()})
            }
            async function removeRoutes(match,fn,behavior){
                const check=urlPredicate(match)
                const selected=[]
                const pending=[]
                for(const [key,item] of handlers){
                    if(item.owner!==owner || (fn!==undefined && fn!==item.fn))continue
                    if(match!==undefined && match!==item.match &&
                       (!(match instanceof RegExp) || String(match)!==String(item.match)))continue
                    selected.push([key,item])
                    item.removed=true
                    if(behavior==="ignoreErrors")item.ignoreErrors=true
                    if(behavior==="wait")pending.push(...item.running)
                }
                try{
                    if(fn===undefined && !check)await raw("unroute",match!==undefined?{pattern:pattern(match)}:{})
                    for(const [key] of selected){
                        if(fn!==undefined || check)await raw("unroute",{id:key})
                        handlers.delete(key)
                    }
                }catch(error){
                    for(const [,item] of selected)item.removed=item.ignoreErrors=false
                    throw error
                }
                if(pending.length)await Promise.all(pending)
            }
            owner.unroute=(match,fn)=>removeRoutes(match,fn)
            owner.unrouteAll=options=>removeRoutes(undefined,undefined,options?.behavior)
            return async(state,callback)=>{
                const existing=state.callbacks.get(callback)
                if(existing)return existing.ready
                const item={}
                state.callbacks.set(callback,item)
                item.ready=expose(undefined,callback,false,"expose-binding",{noGlobal:true,document:true}).then(binding=>{
                    if(state.callbacks.get(callback)!==item){
                        handlers.delete(binding.identifier)
                        throw new Error("Document changed while exposing callback")
                    }
                    item.id=binding.identifier
                    return binding.callbackName
                },error=>{
                    if(state.callbacks.get(callback)===item)state.callbacks.delete(callback)
                    throw error
                })
                return item.ready
            }
        }
        function context(key, options={}) {
            if (contexts.has(key)) return contexts.get(key)
            // A later checkout can have the same name. A retired handle
            // must not enumerate pages from that new checkout.
            const members = () => closed?[]:Array.from(pages.values()).filter(s => s.ctx===key && !s.closed)
            let closed=false
            const recordings=new Map()
            let capture
            let manual
            // The file argument is validated before capture and again
            // on publication. A late disposable only owns its original
            // recording, even after another start on this context.
            async function startHar(path,opts={},kind="manual",start=wide){
                if(typeof path!=="string" || !path.length)throw new TypeError("Expected a HAR file path")
                const {content,resourcesDir}=opts
                const {identifier,route}=await start("har-start",{...opts,path,recordingKind:kind,urlFilter:pattern(opts.urlFilter)})
                let completion
                const finish=async()=>{
                    try{
                        await wide("har-stop",{identifier,path,content,resourcesDir,recordingKind:kind})
                    }finally{
                        recordings.delete(identifier)
                        if(route)handlers.delete(route)
                        if(manual===handle)manual=undefined
                    }
                }
                const handle={dispose:()=>completion??=finish()}
                if(route)handle.route=route
                recordings.set(identifier,handle)
                if(kind==="manual")manual=handle
                return __chDisposable(handle)
            }
            async function finishArtifacts(){
                // A trace still needs its live context when a test closes
                // a page-owned context directly or shuts down its browser.
                let first
                try{await ctx._events.emit("beforeclose",ctx)}catch(error){first=error}
                try{await ctx.request._cancel()}catch(error){first??=error}
                try{await ctx.request.tracing.stopHar()}catch(error){first??=error}
                for(const handle of Array.from(recordings.values())){
                    try{await handle.dispose()}catch(error){first??=error}
                }
                if(first)throw first
            }
            // A gesture can log in a popup, dismiss a sibling tab or
            // trigger an event in a worker. Register all live subscriptions
            // in this context before the gesture. Keep that snapshot even
            // when the gesture removes a page from the live collection.
            async function observe(invoke,source,frame) {
                const subscriptions=new Set()
                const include=events=>{if(events?.active())subscriptions.add(events)}
                include(frame)
                include(source)
                for(const s of pages.values())if(s.ctx===key)include(s.page._events)
                include(ctx._events)
                include(capture)
                for(const events of subscriptions)await events.before()
                try{return await invoke()}
                finally{
                    for(const events of subscriptions){
                        if(closed)break
                        await events.after()
                    }
                }
            }
            async function rawWide(action,params) {
                if(closed)throw new Error("Browser context was closed")
                const target=members()[0]
                return (await send(action,{...params,contextWide:true,context:key??"",tab:target?.tab})).result
            }
            function wide(action,params={}){
                const invoke=()=>observe(()=>rawWide(action,params))
                return defaults.reportApi?defaults.reportApi(action,params,invoke):invoke()
            }
            // Keep protocol receipts internal. Methods declared as
            // Promise<void> must resolve to undefined on both transports.
            async function configure(action,params){await wide(action,params)}
            function cancelWaits(reason){
                ctx._events.cancel(reason,true)
                for(const s of members()){
                    s.closeReason??=reason
                    s.page._events.cancel(s.closeReason,true)
                }
            }
            async function closeContext(release,reason){
                if(closed)return
                if(release && reusable!==ctx)throw new Error("Not the active reusable context")
                if(key===undefined)return api.close({reason})
                let error
                try{await finishArtifacts()}catch(e){error=e}
                cancelWaits(reason)
                await send("context-close",{name:key,release,reason})
                await ctx._didClose()
                if(handlers.size)await retireSockets()
                if(error)throw error
            }
            const ctx = {
                name:key, browser:()=>api,isClosed:()=>closed,
                newCDPSession:page=>cdp.open(ctx,page),
                pages:()=>members().map(s=>s.page),
                // Chromium retired background pages in favor of
                // extension service workers. Keep the legacy query.
                backgroundPages:()=>[],
                serviceWorkers:()=>ctx._services.list(),
                async newPage(options) {
                    if(ctx._ownedPage)throw new Error("Please use browser.newContext() for multi-page scripts")
                    // The URL shorthand predates the options argument.
                    // Never stringify an options object as the first URL.
                    const {url,background}=typeof options==="string"?{url:options}:options??{}
                    const params={background}
                    if (key !== undefined) params.context = key
                    if(closed)throw new Error("Browser context was closed")
                    if (url !== undefined && !handlers.size) params.url = url
                    return observe(async()=>{
                        const row = await send("tab-new",params)
                        if(!background)selected=row.tab
                        const state=bind(row.tab,key)
                        state.recordVideo=!!row.recordVideo
                        state.tree.update(row.realms)
                        state.url=row.url || url || "about:blank"
                        if(url!==undefined && params.url===undefined)await state.page.goto(url)
                        return state.page
                    })
                },
                close:options=>closeContext(false,options?.reason),
                _cancelWaits:cancelWaits,_observe:observe,
                release:reason=>closeContext(true,reason),
                async _didClose(){
                    if(closed)return
                    const retiring=members()
                    cancelWaits()
                    closed=true
                    await ctx._services.close()
                    if(reusable===ctx)reusable=undefined
                    for(const [native,local] of nativeContexts)if(local===key)nativeContexts.delete(native)
                    for(const s of retiring){
                        retire(s)
                        await s.page._events.emit("close",s.page)
                        await ctx._events.emit("pageclose",s.page)
                    }
                    contexts.delete(key)
                    await ctx._events.emit("close",ctx)
                },
                _startHar:startHar,_finishArtifacts:finishArtifacts,
                setDefaultTimeout(ms) { options.timeout=ms },
                setDefaultNavigationTimeout(ms) { options.navigationTimeout=ms },
                async _run(action, params={}) {
                    if(closed)throw new Error("Browser context was closed")
                    if(!members().length)await api.info()
                    const page=ctx.pages()[0]
                    if(page)return page._run(action,params)
                    return wide(action,params)
                },
                async cookies(urls) {
                    const rows=await ctx._run("cookie-list",urls===undefined?{}:{urls:list(urls)})
                    return rows.map(c=>{
                        const {name,value,domain,path,expires,httpOnly,secure,sameSite="Lax"}=c
                        const row={name,value,domain,path,expires,httpOnly,secure,sameSite}
                        if(c.partitionKey)row.partitionKey=c.partitionKey.topLevelSite??c.partitionKey
                        return row
                    })
                },
                // Only install page-local inspection helpers on explicit request.
                exposeConsoleApi:()=>configure("expose-console-api",{attribute:testIdAttribute}),
                _exposeConsoleApi:()=>ctx.exposeConsoleApi(),
                async addCookies(cookies){await ctx._run("cookie-add",{cookies})},
                async clearCookies(filter){await ctx._run("cookie-clear",__chCookieFilter(filter))},
                storageState:opts=>ctx._run("state-save",opts),
                async setStorageState(state){await ctx._run("state-load",typeof state==="string"?{filename:state}:{state})},
                grantPermissions:(permissions,opts)=>configure("grant-permissions",{...opts,permissions}),
                clearPermissions:()=>configure("clear-permissions"),
                setExtraHTTPHeaders:headers=>configure("set-headers",{headers}),
                async setUserAgent(userAgent){await wide("set-user-agent",{userAgent})},
                setOffline:offline=>configure("network-state-set",{state:offline?"offline":"online"}),
                setGeolocation:geo=>configure(geo?"set-geolocation":"clear-geolocation",geo||{}),
                _options:options.clientCertificates===undefined?options:{...options,clientCertificates:undefined}
            }
            ctx.clock=clock(wide)
            ctx._debug=__chDebugger(send,delay,()=>options.timeout??timeout)
            const remote=()=>ctx._channelDebug??=__chChannelDebugger(wide,delay,()=>options.timeout??timeout)
            Object.defineProperty(ctx,"debugger",{enumerable:true,get:()=>channel?remote().api():ctx._debug.api()})
            // The recording can begin before the first page exists. A sink
            // uses the same idle scheduler as page events. A plain export
            // costs no polling and drains its queue on read or stop.
            function recordingSink(sink){
                let dispatching=false, failure
                const events={
                    listening:()=>!closed && capture===events && !failure,
                    active:()=>!dispatching,
                    failed:error=>{failure=error},
                    async before(){if(failure)throw failure},
                    async after(){
                        if(!events.listening() || dispatching)return
                        dispatching=true
                        try{
                            const result=await rawWide("recording-read",{recorderEvents:true,eventsOnly:true})
                            events.deliver(result)
                        }finally{dispatching=false}
                    },
                    deliver(result){
                        const rows=result.events
                        delete result.events
                        if(failure)throw failure
                        if(result.truncated)throw new Error("Context recording exceeded its event or program limit")
                        for(const row of rows??[]){
                            const state=closedPages.get(row.tab)??bind(row.tab,key)
                            sink[row.event]?.(state.page,row.data,row.code)
                        }
                    }
                }
                return events
            }
            async function recorded(action,opts){
                const current=capture
                if(action==="recording-stop")capture=undefined
                const result=await rawWide(action,{...opts,recorderEvents:!!current})
                if(current)current.deliver(result)
                return result
            }
            ctx.recording={
                async start(options={},sink){
                    const row=await rawWide("recording-start",{options:{testIdAttributeName:testIdAttribute,...options}})
                    if(sink)listeners.watch(capture=recordingSink(sink))
                    return row
                },
                read:()=>recorded("recording-read"),
                stop:opts=>recorded("recording-stop",opts)
            }
            ctx._startRecording=async(options,sink)=>{await ctx.recording.start({language:"javascript",...options},sink)}
            ctx._stopRecording=async()=>{await ctx.recording.stop()}
            ctx.showRecorder=ctx._showRecorder=async (options={})=>{
                if(channel)return remote().show(options)
                await wide("show-recorder",{options})
                ctx._panel=true
            }
            ctx.closeRecorder=async()=>{
                if(channel)throw new Error("Close the inspector window on the browser host")
                await wide("close-recorder")
                ctx._panel=false
            }
            ctx.credentials={
                async install(){await wide("credentials-install",{})},
                create:(rpId,options={})=>wide("credentials-create",{rpId,options}),
                get:({rpId,id}={})=>wide("credentials-get",{rpId,id}),
                async delete(id){await wide("credentials-delete",{id})}
            }
            ctx._services=__chServiceWorkers(ctx,wide,attachHandles)
            ctx.request=__chRequestContext(wide,ctx,defaults)
            // Keep the tracing scope even when the last tab has closed
            // or when start() precedes the first page in this context.
            ctx.tracing=__chTracing(wide,(path,opts)=>startHar(path,opts),async()=>{if(manual)await manual.dispose()})
            routing(ctx,wide)
            ctx.setHTTPCredentials=credentials=>configure("set-http-credentials",{credentials})
            ctx._events=__chEmitter(ctx,rawWide,async row=>{
                if(row.event==="serviceworker" || row.data?.kind==="service_worker" ||
                    (row.data?.workerId && row.tab===row.data.workerId) || ctx._services.get(row.tab))
                    return ctx._services.decode(row)
                const target=closedPages.get(row.tab)??bind(row.tab,key)
                return target.page._decode(row)
            },true,()=>options.timeout??timeout,delay,undefined,listeners)
            contexts.set(key,ctx)
            return __chDisposable(ctx,"close")
        }
        function makePage(state,frames,frame) {
            const dialogs=new Map()
            let closing
            // Reserve a cursor before asking for unload. Firefox can
            // acknowledge first and open a dialog later. Return control
            // at that prompt so a separate waiter can answer it.
            async function observeClose(attempt,allowDialog) {
                let after=attempt.after
                while(closing===attempt && !state.closed){
                    const waitMs=Math.min(200,attempt.until-Date.now())
                    if(waitMs<=0)throw new errors.TimeoutError("Timed out waiting for page close")
                    const batch=await raw("events",{after,waitMs})
                    after=batch.cursor
                    for(const event of batch.events){
                        if(event.event==="close"){
                            if(!state.closed)retire(state)
                            closing=undefined
                            return
                        }
                        if(allowDialog && event.event==="dialog" && event.data.type==="beforeunload"){
                            await dispatchDialog({tab:state.tab,dialog:event.data})
                            return
                        }
                    }
                }
            }
            // Page settings take precedence over inherited context
            // settings, even for the page's ordinary action timeout.
            function navigationLimit(opts) {
                return state.navigationTimeout??state.timeout??opts.navigationTimeout??opts.timeout??navigationTimeout??timeout
            }
            async function raw(action, params={}) {
                if (state.closed && action!=="events") throw new Error("Page was closed")
                if(frame?.detached)throw new Error("Frame detached")
                const p={...params,frames}
                const signal=p.signal
                delete p.signal
                checkSignal(signal)
                // Suspending an operation preserves the browser's
                // original call stack while JavaScript answers a prompt.
                if(["handle-eval","handle-wait","handle-property","handle-json","eval","goto","reload","go-back","go-forward","click","dblclick",
                    "tap","press","keydown","keyup","type","fill","select","set-content","dispatch-event","wait-for-timeout",
                    "mousemove","mousedown","mouseup","mousewheel","insert-text","check","uncheck","hover","focus","drag",
                    "add-script","add-style",
                    "wait-for-load-state","wait-for-network-idle","wait-for-url","webmcp-call"].includes(action))p._dialogs=true
                if(frame?.parentId)p.frameId=frame.id
                if (state.tab) p.tab=state.tab
                const opts=context(state.ctx)._options
                const limit=navigationActions.includes(action) ? navigationLimit(opts) : state.timeout ?? opts.timeout
                if (limit !== undefined && p.timeout===undefined) p.timeout=limit
                // The signal is local to this interpreter. Only a pending
                // native operation can be abandoned, never its siblings.
                if(action==="run-before-unload"){
                    if(closing)return
                    const budget=(p.timeout??timeout??30000)||Infinity
                    const attempt={budget,until:Date.now()+budget}
                    closing=attempt
                    try{
                        attempt.after=await raw("event-cursor")
                        await send(action,{...p,_dialogs:true},state.overlays,signal)
                        await observeClose(attempt,true)
                    }catch(error){
                        closing=undefined
                        throw error
                    }
                    return
                }
                const debug=context(state.ctx)._channelDebug
                const inspector=debug?.active()?debug:undefined
                let row
                try{row=await send(action,p,state.overlays,signal,inspector)}
                finally{if(inspector && !state.closed)await inspector.drain()}
                if (!state.tab && row.tab && action!=="tab-close") {
                    state.tab=row.tab
                    state.ctx=row.browserInfo?.context??state.ctx
                    state.recordVideo=!!row.recordVideo
                    pages.set(row.tab,state)
                    state.tree.update(row.realms)
                }
                if (row.url && action!=="tab-close") state.url=row.url
                if (action==="tab-select")selected=state.tab
                if (action==="tab-close") {
                    retire(state)
                    if(handlers.size)await retireSockets()
                }
                return row.result
            }
            let internal=false
            function run(action,params={}) {
                if(defaults.reportApi && !internal && !params._expect && action!=="assertion-value")
                    return defaults.reportApi(action,params,()=>runAction(action,params),frames)
                return runAction(action,params)
            }
            function runAction(action,params) {
                const ctx=context(state.ctx)
                if(ctx._channelDebug?.active()){
                    if(internal)params={...params,_debugInternal:true}
                    return perform(action==="pause"?"inspector-pause":action,params)
                }
                const debug=ctx._debug
                if(ctx._panel && !internal && !debug.active(action))
                    return perform(action==="pause"?"inspector-pause":action,{...params,_inspector:true,_cooperative:true,_callbacks:true})
                if(!internal && debug.active(action))
                    return debug.invoke(action,params,state,raw,p=>perform(action,p))
                return perform(action,params)
            }
            async function act(action,params){await run(action,params)}
            async function perform(action,params) {
                if(state.closed)throw new Error("Page was closed")
                try {
                    return await state.page.context()._observe(()=>raw(action,params),state.page._events,events)
                } finally {
                    // A renderer gesture can open a window or log from
                    // the main process through the app's own IPC.
                    if(applicationEvents)await applicationEvents()
                }
            }
            // Locator descriptors serialize regular expressions and nested
            // filters as data, including when page strings contain quotes.
            const frameScope=JSON.stringify([frame?.parentId?frame.id:null,frames])
            function steps(selector,entering=false) {
                if (selector && selector._steps) {
                    // A FrameLocator can scope a locator from its base
                    // frame. Its nested filters still belong to one frame.
                    const local=selector._frameScope===frameScope ||
                        (entering && frames.length && selector._frameScope===JSON.stringify([frame?.parentId?frame.id:null,[]]))
                    if(selector.page()!==state.page || !local)
                        throw new Error("Locators must belong to the same page and frame")
                    return selector._steps
                }
                if (Array.isArray(selector)) return selector
                if (typeof selector!=="string") throw new TypeError("Expected a selector or locator")
                const attr=/^([a-zA-Z0-9_-]+)=/.exec(selector)
                if(attr && registered.has(attr[1]))return [{by:"custom",engine:attr[1],value:selector.slice(attr[0].length)}]
                // A registered engine owns its opaque body. Built-in
                // chains use the CLI and protocol's quoted Rust parser.
                return __chBrowserSelector(selector)
            }
            function filter(opts) {
                const v={...opts}
                for (const key of ["has","hasNot"]) if (v[key]) v[key]=steps(v[key])
                for (const key of ["hasText","hasNotText"]) if (v[key] !== undefined) v[key]=pattern(v[key])
                return {by:"filter",value:v}
            }
            function lookup(prefix) {
                const methods = {
                    locator(selector,opts){
                        const path=steps(selector,true)
                        // An inner locator is queried under each matching
                        // parent, including positional steps in that query.
                        const scoped=prefix.length && selector?._steps?[{by:"within",value:path}]:path
                        return loc(prefix.concat(scoped,opts?[filter(opts)]:[]))
                    },
                    // Convert once before crossing the host boundary. Both
                    // native and remote engines receive the same data tree.
                    getByAriaSnapshot(source,opts={}){
                        if(typeof source!=="string")throw new TypeError("Expected an ARIA template string")
                        const value=__chAriaTemplate(source,opts.children).wire()
                        return loc(prefix.concat([{by:"ariaTemplate",value}]))
                    },
                    frameLocator:selector=>makePage(state,frames.concat([prefix.concat(steps(selector))]),frame)
                }
                for (const by of ["role","text","label","placeholder","altText","title","testId","ref"]) {
                    const method="getBy"+by[0].toUpperCase()+by.slice(1)
                    methods[method]=(value,options={})=>{
                        const opts={...options}
                        if(by==="testId")opts.attribute??=testIdAttribute
                        if (opts.name!==undefined) opts.name=pattern(opts.name)
                        if (opts.description!==undefined)opts.description=pattern(opts.description)
                        return loc(prefix.concat([{by,value:pattern(value),options:opts}]))
                    }
                }
                return methods
            }
            // A mask may target a different frame of the same page. Pass
            // its own frame chain, never the opaque JS object or a tab
            // index that could change while awaiting the screenshot.
            async function screenshotData(op,opts={},action="screenshot") {
                const options={...opts,_bytes:true}
                if(options.mask!==undefined) {
                    if(!Array.isArray(options.mask))throw new TypeError("Expected mask locators")
                    options.mask=options.mask.map(locator=>{
                        if(!locator?._steps || locator.page()!==state.page)
                            throw new TypeError("Screenshot masks must be locators on this page")
                        const [frameId,frames]=JSON.parse(locator._frameScope)
                        return {frameId,frames,target:locator._steps}
                    })
                }
                return await op(action,options)
            }
            // Wire assertions can carry graph values but never an
            // element from an unrelated page or interpreter.
            function channelAssertions(op,target){
                // Baselines never come from a path here. Passing bytes
                // explicitly opts into comparison by this browser.
                async function capture(opts={}){
                    const params={type:"png",caret:"hide",animations:"disabled",scale:"css",_expect:true}
                    for(const key of ["type","animations","caret","clip","fullPage","mask","maskColor",
                        "omitBackground","scale","style","stylePath","signal","timeout","threshold",
                        "maxDiffPixels","maxDiffPixelRatio","isNot","quality","comparator"])
                        if(opts[key]!==undefined)params[key]=opts[key]
                    if(opts.expected!==undefined){
                        if(!(opts.expected instanceof Uint8Array))throw new TypeError("Expected screenshot bytes")
                        params.expected=__chBase64(opts.expected)
                    }
                    if(params.timeout!==undefined && (!Number.isFinite(params.timeout)||params.timeout<0))
                        throw new TypeError("Expected a non-negative screenshot timeout")
                    return screenshotData(op,params,"expect-screenshot")
                }
                return {
                    _expectScreenshotData:capture,
                    async expectScreenshot(options){
                        const row=await capture(options)
                        for(const key of ["actual","previous","diff"])
                            if(row[key]!==undefined)row[key]=__chBytes({base64:row[key]})
                        return row
                    },
                    _canExpect:()=>channel && target?.[0]?.by!=="handle" && !state.overlays.active(),
                    async _wireExpect(params){
                        if("expectedValue" in params){
                            const data=attachHandles.pack(params.expectedValue)
                            if(data.handles.length)throw Error("Expected a property value without live handles")
                            // A peer's deep comparison may recurse forever
                            // on graph links. Compare those in this VM,
                            // where equality tracks the active object pairs.
                            const linked=row=>row[0]==="link" ||
                                (row[0]==="object" || row[0]==="list") && row[1].some(([,child])=>linked(child))
                            if(linked(data.arg))return null
                            params.expectedValue=data.arg
                            params._encoded=true
                        }
                        const result=await op("expect",params)
                        if(result.received!=null)result.received=attachHandles.decode(result.received)
                        return result
                    }
                }
            }
            function portableLocator({frames,target}){
                let scope=state.page
                for(const owner of frames)scope=scope.locator(owner).contentFrame()
                return scope.locator(target)
            }
            function loc(target,query) {
                // Raw Page and Frame selectors use the active context's
                // strictness. Locator actions always require one match.
                const op=(action,params)=>run(action,{...params,target,_selectorQuery:query})
                const change=async(action,params)=>{await op(action,params)}
                const nested=step=>loc(target.concat([step]))
                const locator={
                    ...lookup(target), ...channelAssertions(op,target), _steps:target, _run:op, _frameScope:frameScope,
                    page:()=>state.page, first:()=>locator.nth(0), last:()=>locator.nth(-1),
                    nth:i=>nested({by:"nth",value:i}), filter:opts=>nested(filter(opts)),
                    visible:()=>nested(filter({visible:true})),
                    and:other=>nested({by:"and",value:steps(other)}),
                    or:other=>nested({by:"or",value:steps(other)}),
                    within:parent=>loc(steps(parent).concat([{by:"within",value:target}])),
                    contentFrame:()=>makePage(state,frames.concat([target]),frame),
                    _screenshotData:opts=>screenshotData(op,opts),
                    async screenshot(opts){return __chBytes(await screenshotData(op,opts))},
                    async all(){return Array.from({length:await locator.count()},(_,i)=>locator.nth(i))},
                    allInnerTexts:()=>op("texts",{inner:true}),
                    allTextContents:()=>op("texts"),
                    fill:(text,opts)=>change("fill",{...opts,text}),
                    press:(key,opts)=>change("press",{...opts,key}),
                    pressSequentially:(text,opts)=>change("type",{...opts,text}),
                    type:(text,opts)=>change("type",{...opts,text}),
                    getAttribute:(name,opts)=>op("attribute",{...opts,name}),
                    setChecked:(checked,opts)=>change(checked?"check":"uncheck",opts),
                    selectOption:(values,opts)=>op("select",{...opts,...attachHandles.selection(values)}),
                    async setInputFiles(files,opts){await op("upload",{...opts,...fileArgs(files)})},
                    async drop({files=[],data},opts){await op("drop",{...opts,data,...fileArgs(files)})},
                    dragTo(to,opts){
                        if(!to?._steps || to._frameScope===frameScope)
                            return change("drag",{...opts,to:steps(to)})
                        // A drag spans two independent frame paths. Both must
                        // start at the same Page or explicit Frame so the
                        // protocol can send them in one input operation.
                        const [root,toFrames]=JSON.parse(to._frameScope)
                        if(to.page()!==state.page || root!==(frame?.parentId?frame.id:null))
                            throw new Error("Drag locators must share a page and frame root. Use frameLocator for child frames")
                        return change("drag",{...opts,to:to._steps,toFrames})
                    },
                    async dispatchEvent(type,eventInit={},opts){
                        // Event dictionaries can refer to live objects
                        // such as a shared DataTransfer or relatedTarget.
                        await op("dispatch",{...opts,type,...attachHandles.pack(eventInit)})
                    },
                    async highlight(opts={}) {
                        const identifier=await op("highlight",{...opts,disposable:true})
                        let done
                        return __chDisposable({dispose:()=>done??=act("hide-highlight",{identifier})})
                    },
                    async hideHighlight(){await op("hide-highlight")},
                    async waitFor(opts){await op("wait-for",opts)},
                    describe:description=>({...locator,description:()=>description}),
                    description:()=>null,
                    generateLocator:opts=>op("generate-locator",{attribute:testIdAttribute,...opts}),
                    async normalize(){return portableLocator(await op("normalize-locator",{attribute:testIdAttribute}))},
                    toString:()=>__chLocatorText(frames,target)
                }
                const actions={click:"click",dblclick:"dblclick",tap:"tap",hover:"hover",check:"check",uncheck:"uncheck",focus:"focus",
                    blur:"blur",clear:"clear",selectText:"select-text",scrollIntoViewIfNeeded:"scroll"}
                for (const k of Object.keys(actions)) locator[k]=opts=>change(actions[k],opts)
                const reads={count:"count",innerText:"inner-text",innerHTML:"inner-html",textContent:"text-content",inputValue:"input-value",
                    isVisible:"visible",isHidden:"hidden",isEnabled:"enabled",isDisabled:"disabled",isEditable:"editable",
                    isChecked:"checked",boundingBox:"bounding-box",
                    ariaSnapshot:"aria-snapshot",ariaSnapshotJSON:"aria-snapshot-json",
                    read:"read"}
                for (const k of Object.keys(reads)) locator[k]=opts=>op(reads[k],opts)
                attachLocator(locator,target,query)
                return locator
            }
            // Resolve the current origin at call time. Retaining this
            // object across navigation must never pin an earlier origin.
            function storage(name){
                return {
                    items:()=>run(name+"-list"),
                    getItem:key=>run(name+"-get",{key}),
                    async setItem(key,value){await run(name+"-set",{key,value})},
                    async removeItem(key){await run(name+"-delete",{key})},
                    async clear(){await run(name+"-clear")}
                }
            }
            const page={
                ...lookup([]), ...channelAssertions(run), _run:run, context:()=>state.owner??context(state.ctx), id:()=>state.tab,
                addLocatorHandler:state.overlays.add,removeLocatorHandler:state.overlays.remove,
                _baseURL:()=>context(state.ctx)._options.baseURL??baseURL,
                localStorage:storage("localstorage"),sessionStorage:storage("sessionstorage"),
                get request(){return page.context().request},
                goto:(url,opts)=>navigate("goto",{...opts,url}),
                title:()=>run("title"),url:()=>frame?.url??state.url, currentURL:()=>run("url"),
                content:({includeShadow}={})=>run("content",{includeShadow}),
                async setContent(html,opts){await run("set-content",{...opts,html})},
                reload:opts=>navigate("reload",opts),goBack:opts=>navigate("go-back",opts),goForward:opts=>navigate("go-forward",opts),
                async close(options={}){
                    if(state.closed)return
                    const owner=page.context()
                    if(owner._ownedPage===page)return owner.close(options)
                    state.closeReason=options.reason
                    if(!options.runBeforeUnload)events.cancel(options.reason)
                    await run(options.runBeforeUnload?"run-before-unload":"tab-close")
                },isClosed:()=>state.closed,
                pause:()=>act("pause"),
                _wrapApiCall(fn,options={}){
                    // Snapshot the flag when the operation is issued.
                    // Never suppress unrelated work while a promise waits.
                    const prior=internal
                    internal=prior || !!options.internal
                    try{return fn()}finally{internal=prior}
                },
                async pickLocator(opts){return portableLocator(await run("pick-locator",{...opts,attribute:testIdAttribute}))},
                async cancelPickLocator(){await run("cancel-pick-locator")},
                async hideHighlight(){await run("hide-highlight")},
                opener:async()=>pages.get(state.opener)?.page ?? null,
                bringToFront:()=>act("tab-select"),mainFrame:state.tree.main,
                page:()=>state.page,frame:state.tree.find,frames:state.tree.frames,workers:()=>state.tree.workers(),
                name:()=>frame?.name??"",isDetached:()=>state.closed || !!frame?.detached,
                parentFrame:()=>frame?.parentId?state.tree.get(frame.parentId):null,
                childFrames:()=>state.tree.children(frame?.id),_frameId:()=>frame?.id,_loader:()=>frame?.loaderId,
                _resolveFrame:state.tree.get,_worker:state.tree.byWorker,
                _contentFrame:async target=>state.tree.get(await run("content-frame",{target})),
                setDefaultTimeout(ms){state.timeout=ms},setDefaultNavigationTimeout(ms){state.navigationTimeout=ms},
                async setViewportSize(size){await run("resize",size)},
                viewportSize:()=>state.viewport ? {...state.viewport} : null,emulateMedia:opts=>act("emulate-media",opts),
                setExtraHTTPHeaders:headers=>act("set-headers",{headers}),
                _screenshotData:opts=>screenshotData(run,opts),
                async screenshot(opts){return __chBytes(await screenshotData(run,opts))},
                async pdf(opts){return __chBytes(await run("pdf",{...opts,_bytes:true}))},
                snapshot:opts=>run("snapshot",opts),ariaSnapshot:opts=>run("aria-snapshot",opts),
                ariaSnapshotJSON:opts=>run("aria-snapshot-json",opts),find:(query,opts)=>run("find",{...opts,query}),
                webmcp:{
                    async tools(opts={}){
                        const row=await run("webmcp-list",{timeout:opts.timeout,signal:opts.signal,frameOnly:true})
                        return row.tools
                    },
                    async callTool(name,params={},opts={}){
                        return (await run("webmcp-call",{name,params,timeout:opts.timeout,signal:opts.signal,frameOnly:true})).output
                    }
                },
                consoleMessages:async opts=>(await run("console",{...opts,onlyMessages:true,limit:200,level:"debug",_console:true})).map(data=>decode({event:"console",data})),
                pageErrors:async opts=>(await run("page-errors",{...opts,limit:200})).map(pageError),
                async clearConsoleMessages(){await run("console",{onlyMessages:true,clear:true})},
                async clearPageErrors(){await run("page-errors",{clear:true})},
                // The browser timer ends on page closure. Do not race
                // it against a shorter default timeout on the channel.
                waitForTimeout:ms=>act("wait-for-timeout",{ms,timeout:0}),
                waitForURL:(url,opts={})=>typeof url==="function" || url instanceof RegExp || url instanceof URLPattern
                    ?waitNavigation(url,opts,true):act("wait-for-url",{...opts,url:pattern(url)}),
                waitForLoadState:(state="load",opts)=>act("wait-for-load-state",{...opts,state}),
                waitForNetworkIdle:opts=>act("wait-for-network-idle",opts),
                requestGC:()=>act("request-gc"),dragAndDrop:(from,to,opts)=>loc(steps(from),"one").dragTo(to,opts),
                recording:{start:()=>run("recording-start"),read:()=>run("recording-read"),
                    stop:opts=>run("recording-stop",opts)},
                keyboard:{
                    press:(key,opts)=>act("press",{...opts,key}),down:key=>act("keydown",{key}),up:key=>act("keyup",{key}),
                    type:(text,opts)=>act("type",{...opts,text}),insertText:text=>act("insert-text",{text})
                },
                mouse:{
                    move:(x,y,opts)=>act("mousemove",{...opts,x,y}),down:opts=>act("mousedown",opts),up:opts=>act("mouseup",opts),
                    wheel:(dx,dy)=>act("mousewheel",{dx,dy}),click:(x,y,opts)=>act("click",{...opts,x,y}),
                    dblclick:(x,y,opts)=>act("dblclick",{...opts,x,y})
                },
                touchscreen:{tap:(x,y)=>act("tap",{x,y})}
            }
            const register=routing(page,raw,run)
            if(!frames.length && !frame)state.register=register
            const attachLocator=attachHandles(page,run,loc,fn=>state.register(state,fn))
            if(!frames.length)cdp.bind(page,state,frame)
            if(frame){
                page.frameElement=async()=>{
                    const parent=page.parentFrame()
                    if(!parent)throw new Error("Main frame has no owner element")
                    return parent._frameOwner(frame.id)
                }
            }
            if(frames.length){
                const owner=frames[frames.length-1]
                const parent=()=>makePage(state,frames.slice(0,-1),frame)
                page.owner=()=>parent().locator(owner)
                page.nth=index=>parent().locator(owner).nth(index).contentFrame()
                page.first=()=>page.nth(0)
                page.last=()=>page.nth(-1)
            }
            const traffic=__chTraffic(page,raw)
            async function navigate(action,opts){
                const data=await run(action,{...opts,response:true})
                return traffic.navigation(data)
            }
            function portable(tab) {
                // The page and popup journals can be consumed in either
                // order. A delayed announcement must not resurrect a
                // closed tab or rewind a page that has navigated since.
                const retired=closedPages.get(tab.id)
                if(retired)return retired.page
                const child=bind(tab.id,nativeContexts.get(tab.context)??state.ctx)
                child.url??=tab.url
                child.opener??=tab.opener
                return child.page
            }
            function decode(row){
                const data=row.data
                switch(row.event){
                    case "webmcptoolsupdated":return state.tree.get(data.frameId)
                    case "websocket":return state.tree.socket(data)
                    case "framenavigated":case "frameattached":case "framedetached":return state.tree.frame(data)
                    case "worker":case "serviceworker":case "workerclosed":return state.tree.worker(data)
                    case "request":case "requestfinished":case "requestfailed": return traffic(data)?.request
                    case "response": return traffic(data)?.response
                    case "popup":case "page":return portable(data)
                    case "dialog":case "dialogclosed":{
                        const identifier=data.identifier
                        if(dialogs.has(identifier))return dialogs.get(identifier)
                        const answer=(action,text)=>{
                            if(dialog._answer)throw new Error("Dialog already handled")
                            const attempt=data.type==="beforeunload" && closing
                            const pending=raw(action,{identifier,text})
                            if(!attempt)return dialog._answer=pending
                            return dialog._answer=pending.then(async()=>{
                                if(action==="dialog-accept"){
                                    // A waiter can answer after close() returned.
                                    // Drain the original subscriptions even when
                                    // no other page operation follows the reply.
                                    attempt.until=Date.now()+attempt.budget
                                    await observeClose(attempt,false)
                                    await events.after()
                                    if(!page.context().isClosed())await page.context()._events.after()
                                }
                                if(closing===attempt)closing=undefined
                            })
                        }
                        const dialog={_id:identifier,type:()=>data.type,message:()=>data.message,defaultValue:()=>data.defaultPrompt||"",page:()=>page,
                            accept:text=>answer("dialog-accept",text),dismiss:()=>answer("dialog-dismiss")}
                        if(dialogs.size>=32)dialogs.delete(dialogs.keys().next().value)
                        dialogs.set(identifier,dialog)
                        return dialog
                    }
                    case "filechooser":{
                        const frame=state.tree.get(data.frameId)??state.page
                        const chooserId=data.chooserId
                        return frame._chooserElement(chooserId).then(element=>({
                            page:()=>state.page,element:()=>element,isMultiple:()=>data.multiple,
                            async setFiles(files,opts){await frame._run("upload",{...opts,...fileArgs(files),chooserId})},
                            async cancel(){await frame._run("cancel-file-chooser",{chooserId})}
                        }))
                    }
                    case "download":{
                        // Download ownership ends with the context. Keep
                        // the initiating tab even when its page is gone.
                        const tab=state.tab
                        return __chDownload(state.page,data,async(action,params)=>
                            (await send(action,{...params,tab})).result)
                    }
                    case "console":return data.workerUrl===undefined
                        ?__chConsole(data,state.page,state.tree.byWorker(data.workerId),attachHandles)
                        :context(state.ctx)._services.decode(row)
                    case "pageerror":return pageError(data)
                    case "weberror":{
                        const error=pageError(data)
                        return {page:()=>page,error:()=>error,location:()=>({url:data.url||"",line:data.lineNumber??0,column:data.columnNumber??0})}
                    }
                    case "pageclose":case "close":
                        if(!state.closed)retire(state)
                        return page
                    case "pageload":case "crash":case "load":case "domcontentloaded":return page
                    default:return data
                }
            }
            const events=__chEmitter(page,raw,decode,false,()=>state.timeout??context(state.ctx)._options.timeout??timeout,delay,state.untilClose,listeners)
            // Keep the originating tab even after the page is removed from
            // the context. A pending save must leave the host available to
            // close that same page or to observe its popup being dismissed.
            page.video=()=>{
                if(!state.recordVideo && !contexts.get(state.ctx)?._options.recordVideo)return null
                const tab=state.tab
                async function transfer(action,path){
                    let result
                    do {result=(await send(action,{tab,path})).result} while(result?.pending)
                    return result
                }
                return state.movie??={
                    path:()=>transfer("page-video-path"),
                    saveAs:path=>transfer("page-video-save",path),
                    delete:()=>transfer("page-video-delete")
                }
            }
            page.clock=clock(run)
            page.coverage={
                startJSCoverage:opts=>act("coverage-start",{...opts,kind:"js"}),
                stopJSCoverage:()=>run("coverage-stop",{kind:"js"}),
                startCSSCoverage:opts=>act("coverage-start",{...opts,kind:"css"}),
                stopCSSCoverage:()=>run("coverage-stop",{kind:"css"})
            }
            page.screencast={
                async start(opts={}){
                    const {onFrame,...options}=opts
                    if(onFrame!==undefined && typeof onFrame!=="function")throw new TypeError("Expected an onFrame callback")
                    const info=await run("video-start",{...options,onFrame:!!onFrame,framesOnly:!!onFrame&&!options.path&&!options.format})
                    if(onFrame)handlers.set(info.handler,{invoke:async frame=>{
                        const {timestamp,viewportWidth,viewportHeight}=frame
                        await onFrame({data:__chBytes(frame),timestamp,viewportWidth,viewportHeight})
                    }})
                    state.screencast=info
                    let done
                    return __chDisposable({dispose:()=>done??=(state.screencast===info?page.screencast.stop():Promise.resolve())})
                },
                async stop(opts){
                    const info=state.screencast
                    try{
                        if(info?.handler){
                            const last=await run("video-drain")
                            if(last)await handlers.get(info.handler).invoke(last)
                            if(state.screencast!==info)return
                        }
                        return await run("video-stop",opts)
                    }
                    finally{
                        if(info?.handler)handlers.delete(info.handler)
                        if(state.screencast===info)state.screencast=undefined
                    }
                },
                async showActions(opts){
                    await run("video-show-actions",opts)
                    let done
                    return __chDisposable({dispose:()=>done??=page.screencast.hideActions()})
                },
                hideActions:()=>act("video-hide-actions"),
                showChapter:(title,opts)=>act("video-chapter",{...opts,title,timeout:(opts?.duration??2000)+5000}),
                async showOverlay(html,opts){
                    const identifier=await run("video-overlay",{...opts,html})
                    let done
                    return __chDisposable({dispose:()=>done??=act("video-remove-overlay",{identifier})})
                },
                showOverlays:()=>act("video-overlays",{visible:true}),
                hideOverlays:()=>act("video-overlays",{visible:false})
            }
            // Main-frame and page listeners share one event source.
            // Route updates by the actual frame object, even after
            // another frame has reused a previous document's name.
            if(frame && !frame.parentId)page.webmcp=state.page.webmcp
            else __chChildEvents(page.webmcp,state.page??page,{toolsupdated:"webmcptoolsupdated"},
                (_,owner)=>owner===(frame?page:page.mainFrame()),()=>undefined)
            page._events=events
            page._decode=decode
            page.waitForRequest=(match,opts)=>page.waitForEvent("request",{...opts,predicate:__chMatchURL(match,page._baseURL())})
            page.waitForWebSocket=opts=>page.waitForEvent("websocket",opts)
            page.waitForResponse=(match,opts)=>page.waitForEvent("response",{...opts,predicate:__chMatchURL(match,page._baseURL())})
            // Read the current frame only after reserving a cursor. A
            // same-task navigation can commit between the two operations.
            // Its event remains visible even if the predicate is async.
            async function waitNavigation(url,opts,includeCurrent){
                const defaults=context(state.ctx)._options
                const ms=opts.timeout??navigationLimit(defaults)??30000
                const end=ms?Date.now()+ms:Infinity
                const selectedFrame=()=>frame?page:page.mainFrame()
                const matches=__chMatchURL(url,page._baseURL(),true)
                const phase=opts.waitUntil==="networkidle0"?"networkidle":opts.waitUntil??"load"
                if(!["commit","load","domcontentloaded","networkidle"].includes(phase))
                    throw new TypeError("Unknown navigation wait state")
                const key=await events.navigation({
                    timeout:ms,signal:opts.signal,
                    predicate:event=>event.frame===selectedFrame() && matches({url:()=>event.url})
                },includeCurrent?selectedFrame:null)
                __chCheckSignal(opts.signal)
                if(phase!=="commit"){
                    const left=ms?Math.max(1,end-Date.now()):0
                    await page.waitForLoadState(phase,{timeout:left,signal:opts.signal})
                }
                // A hash change or history update has no new HTTP
                // response even though the frame keeps its old loader.
                if(includeCurrent)return
                if(!key)return null
                return traffic.navigation(await raw("request-metadata",{document:true,loaderId:key}))
            }
            // Generation is available only inside a running test worker.
            // A reviewed callback can also run in an ordinary script.
            page.perform=async(task,callback)=>{
                if(defaults.perform)return defaults.perform(page,task,callback)
                if(typeof callback!=="function")throw new Error("page.perform requires a callback outside ch test")
                return callback(page)
            }
            page.waitForNavigation=(opts={})=>waitNavigation(opts.url,opts,false)
            page.requests=async()=>(await raw("requests",{all:true,static:true,limit:100,metadata:true})).map(row=>traffic(row).request)
            for (const action of ["click","dblclick","tap","hover","check","uncheck","focus","fill","press","type","getAttribute",
                "setChecked","selectOption","setInputFiles","dispatchEvent","innerText","innerHTML","textContent","inputValue",
                "isVisible","isHidden","isEnabled","isDisabled","isEditable","isChecked"])
                page[action]=(selector,...args)=>loc(steps(selector),"one")[action](...args)
            return frame || frames.length?page:__chDisposable(page,"close")
        }
        async function createContext(opts,reuse) {
            // Tests also open contexts directly from the worker browser.
            // Capture the effective settings now. A later case may change
            // the defaults while an existing handle is still in scope.
            opts={...defaults.context,...opts}
            const {recordHar,name,logger:local,...settings}=opts
            sink(local)
            const key=name || autoName("context")
            const row=await send("context-new",{name:key,options:__chClientOptions(settings),reuse})
            nativeContexts.set(row.result,key)
            if(defaults.actionTimeout && opts.timeout===undefined)opts.timeout=defaults.actionTimeout
            if(defaults.navigationTimeout && opts.navigationTimeout===undefined)opts.navigationTimeout=defaults.navigationTimeout
            const ctx=context(key,opts)
            try{
                // Restored pages have fresh identities and already exist
                // when the context event fires. Refresh before publishing.
                if(reuse){reusable=ctx;await api.info()}
                if(recordHar)await ctx._startHar(recordHar.path,recordHar,"context")
            }catch(error){await ctx.close();throw error}
            await browserEvents.emit("context",ctx)
            return ctx
        }
        async function releaseContext(reason){
            if(!reusable)await api.info()
            if(reusable)await reusable.release(reason)
        }
        const api={
            session, id:()=>id, name, page:tab=>bind(tab).page,
            userAgent:()=>userAgent, isConnected:()=>connected,
            version:()=>product?.split("/").at(-1),
            browserType:()=>engines[family],
            async bind(title,options={}){return (await send("bind",{...options,title})).result},
            async unbind(){await send("unbind")},
            newBrowserCDPSession:()=>cdp.open(),
            startTracing:cdp.startTracing,stopTracing:cdp.stopTracing,
            async open(opts={}) {
                const {logger:local,...settings}=typeof opts==="string"?{url:opts}:opts
                logger=sink(local)
                await send("open",__chClientOptions(settings))
                return api
            },
            async _openApp(opts,drain){
                const {logger:local,...settings}=opts
                logger=sink(local)
                const result=await send("open",__chClientOptions(settings))
                applicationEvents=drain
                return result.result
            },
            async _attachTransport(stream,opts) {
                if(id || transport)throw new Error("Session already in use")
                transport=__chCDPTransport(host,stream,()=>{
                    if(connected)disconnected().catch(()=>{})
                })
                try{
                    await transport.open()
                    return await api.attach(opts)
                }catch(error){
                    sessions.delete(name)
                    await transport.dispose()
                    throw error
                }
            },
            async attach(opts={}) {
                const {logger:local,...settings}=opts
                logger=sink(local)
                await send("attach",settings)
                context()
                return api
            },
            async connect(opts={}) {
                const {logger:local,...settings}=typeof opts==="string"?{wsEndpoint:opts}:opts
                logger=sink(local)
                await send("connect",settings)
                return api
            },
            async info(){return (await send("info")).result},
            async list(){return (await send("list")).sessions},
            async close(options={}){
                let error
                for(const ctx of contexts.values()){
                    try{await ctx._finishArtifacts()}catch(e){error??=e}
                }
                for(const ctx of contexts.values())ctx._cancelWaits(options.reason)
                await send("close")
                if(error)throw error
            },async detach(){await send("detach")},
            // This factory follows the bound endpoint. The top-level
            // request factory always creates an independent local jar.
            request:__chRequestFactory(host,options=>send("api-new",{options,scoped:true}),defaults),
            newContext:(opts={})=>createContext(opts,false),
            newContextForReuse:(opts={})=>createContext(opts,true),
            _newContextForReuse:(opts={})=>createContext(opts,true),
            disconnectFromReusedContext:releaseContext,
            _disconnectFromReusedContext:releaseContext,
            async newPage(options={}) {
                if (typeof options==="string") return context().newPage(options)
                // This shorthand creates a single-use context. Closing
                // its page must release its storage, routes and video.
                const ctx=await api.newContext(options)
                try{
                    ctx._ownedPage=await ctx.newPage()
                    return ctx._ownedPage
                }catch(error){await ctx.close();throw error}
            },
            contexts:()=>Array.from(contexts.values()),context,
            async pages(){await api.info();return Array.from(pages.values(),s=>s.page)},
            async action(action,params){return (await send(action,params)).result},
            setDefaultTimeout(ms){timeout=ms},setDefaultNavigationTimeout(ms){navigationTimeout=ms}
        }
        const browserEvents=__chEmitter(api,null,null,false,()=>timeout,delay)
        sessions.set(name,api)
        return __chDisposable(api,"close")
    }
    function engine(browser) {
        function launchChannel(options){
            const channel=options.channel??browser
            if(channel!==browser && !(browser==="chromium" && /^(?:(?:chrome|msedge)(?:-beta|-dev|-canary)?|edge)$/.test(channel)))
                throw new Error("Invalid channel for "+browser)
            return channel
        }
        function launch(options={}){
            options={...defaults.launch,...options}
            return session(options.session || autoName("launch")).open({...options,browser:launchChannel(options)})
        }
        async function launchServer(options={}){
            options={...defaults.launch,...options}
            const name=options.session || autoName("server")
            const {logger,...settings}=options
            const start=()=>host({...settings,browser:launchChannel(settings),session:name,action:"launch-server"})
            const invoke=()=>sink(logger)?logged(logger,"browserType.launchServer",start):start()
            const row=await (defaults.reportApi?defaults.reportApi("launch-server",{},invoke):invoke())
            const target={session:name,browserId:row.browserId}
            // A script can stop only its own server. Never expose a
            // native process, OS handles, Node or an arbitrary PID API.
            const child=Object.freeze({pid:row.result.pid})
            let stopping,closed=false
            const stop=action=>stopping??=(async()=>{
                try{
                    await host({...target,action})
                    closed=true
                }catch(error){stopping=undefined;throw error}
                await events.emit("close")
            })()
            const server={
                wsEndpoint:()=>row.result.endpoint,process:()=>child,
                close:()=>stop("server-close"),kill:()=>stop("server-kill"),
                isClosed:()=>closed
            }
            const events=__chEmitter(server,null,null,false,()=>options.timeout,delay)
            return server
        }
        return {
            name:()=>browser,
            executablePath(){
                const path=__chBrowserExecutable(browser)
                if(!path)throw new Error("No installed "+browser+" browser found. Configure a browser preset.")
                return path
            },
            launch,launchServer,
            async connect(endpoint,opts={}) {
                const params=typeof endpoint==="string"?{...opts,wsEndpoint:endpoint}:endpoint
                if(!params || typeof params!=="object")throw new TypeError("Expected a Playwright endpoint or connection options")
                return session(params.session || autoName("connect")).connect({...params,browser})
            },
            async connectOverCDP(endpoint,opts={}) {
                if(browser==="firefox")throw new Error("Firefox requires a Playwright endpoint")
                if(typeof endpoint?.send==="function" && typeof endpoint.close==="function")
                    return session(opts.session || autoName("cdp"))._attachTransport(endpoint,{...opts,browser,overCDP:true})
                const params=typeof endpoint==="string"?{...opts,endpointURL:endpoint}:endpoint
                if(!params || typeof params!=="object")throw new TypeError("Expected an endpoint or connection options")
                const endpointURL=params.endpointURL??params.wsEndpoint
                return session(params.session || autoName("cdp")).attach({...params,endpointURL,browser,overCDP:true})
            },
            async launchPersistentContext(userDataDir,options={}){
                if(typeof userDataDir!=="string")throw new TypeError("Expected a profile name or empty string")
                options={...defaults.context,...options}
                const {recordHar,recordVideo,...settings}=options
                const instance=await launch({...settings,profileKey:userDataDir,options:{recordVideo}})
                const ctx=instance.context(undefined,options)
                try{
                    if(recordHar)await ctx._startHar(recordHar.path,recordHar,"context")
                }catch(error){await instance.close();throw error}
                return ctx
            }
        }
    }
    const engines={chromium:engine("chromium"),firefox:engine("firefox"),webkit:engine("webkit")}
    const _electron={
        launch(options={}){
            const app=session(options.session||autoName("electron"))
            return __chElectron(app,app._openApp,options,attachHandles,delay)
        }
    }
    const _android=__chAndroid(host,delay,errors,name=>session(name||autoName("android")))
    const browser=session()
    return {browser,_electron,_android,page:browser.page(),request:__chRequestFactory(host,undefined,defaults),...engines,expect:__chExpect(delay,host),selectors,devices,errors}
}

// Registrations are private to the live page object in this interpreter.
// Visibility reads and callback actions never recursively check overlays.
// Rust can ask for another check before retrying an action, including
// after mouseover, but never after dispatching a press.
function __chLocatorHandlers(state,delay){
    const entries=new Set()
    const actions=["click","dblclick","hover","tap","drag","check","uncheck","fill","clear",
        "press","type","select","select-text","scroll","drop","upload","wait-for","assertion-value"]
    let busy=false
    function identity(locator){
        if(!locator?._steps || locator.page()!==state.page)
            throw new TypeError("Expected a locator for this page")
        // Object insertion order has no effect on equivalent filters.
        function canonical(value){
            if(Array.isArray(value))return value.map(canonical)
            if(value && typeof value==="object")
                return Object.fromEntries(Object.keys(value).sort().map(k=>[k,canonical(value[k])]))
            return value
        }
        return JSON.stringify(canonical([JSON.parse(locator._frameScope),locator._steps]))
    }
    async function add(locator,handler,{times=Infinity,noWaitAfter=false}={}){
        const key=identity(locator)
        if(typeof handler!=="function")throw new TypeError("Expected a locator handler")
        if(times!==Infinity && (!Number.isInteger(times)||times<0))throw new TypeError("Invalid handler count")
        if(times)entries.add({key,locator,handler,times,noWaitAfter})
    }
    async function remove(locator){
        const key=identity(locator)
        for(const entry of entries)if(entry.key===key)entries.delete(entry)
    }
    function active(){return !busy && entries.size>0}
    function prepare(action,options){
        if(!active() || options.force || !(options._expect || (options.target && actions.includes(action))))return
        const budget=options.timeout??30000
        const end=budget===0?Infinity:Date.now()+budget
        function remaining(phase){
            const left=end-Date.now()
            if(left<=0)throw new Error("Timeout "+budget+"ms exceeded while "+phase)
            return left
        }
        return async ()=>{
            if(!active())return
            let phase="checking locator handlers"
            const timer=budget===0?null:delay()
            const alarm=timer?.wait(remaining(phase))
            // Keep a timed-out callback marked busy until it actually
            // returns. It may be awaiting a promise owned by the script.
            async function invoke(){
                busy=true
                try{
                    for(const entry of Array.from(entries)){
                        if(!entries.has(entry))continue
                        const visible=async()=>entry.locator.isVisible({timeout:budget===0?0:remaining(phase)})
                        if(!await visible() || !entries.has(entry))continue
                        phase="running locator handler"
                        remaining(phase)
                        if(--entry.times===0)entries.delete(entry)
                        await entry.handler(entry.locator)
                        if(!entry.noWaitAfter){
                            phase="waiting for the locator handler trigger to be hidden"
                            while(await visible())await delay(Math.min(50,remaining(phase)))
                        }
                    }
                }finally{busy=false}
            }
            if(!timer)return invoke()
            try{
                await Promise.race([invoke(),alarm.then(()=>{throw new Error("Timeout "+budget+"ms exceeded while "+phase)})])
                options.timeout=remaining(phase)
            }finally{
                timer.cancel()
                await alarm
            }
        }
    }
    return {add,remove,active,prepare}
}
