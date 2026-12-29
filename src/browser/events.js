// A timer and the signal belong to one wait, including time spent in an
// asynchronous predicate. Once it settles, an outstanding journal read may
// return, but cannot start another read or consume another matching event.
async function __chEventWait(name,opts,ms,delay,run,cleanup,untilClose){
    const signal=opts.signal
    __chCheckSignal(signal)
    const end=ms?Date.now()+ms:Infinity
    let active=true,abort,alarm,waiting,closed
    try{
        const pending=[]
        if(untilClose)pending.push(new Promise((_,reject)=>{
            closed=reject
            untilClose.add(closed)
        }))
        if(signal){
            pending.push(new Promise((_,reject)=>{
                abort=()=>{
                    try{__chCheckSignal(signal)}catch(error){reject(error)}
                }
                signal.addEventListener("abort",abort)
            }))
        }
        if(ms){
            alarm=delay()
            waiting=alarm.wait(ms)
            pending.push(waiting.then(()=>{throw new errors.TimeoutError("Timed out waiting for "+name)}))
        }
        const result=run(()=>active,end)
        return await (pending.length?Promise.race([result,...pending]):result)
    }finally{
        active=false
        if(closed)untilClose.delete(closed)
        if(abort)signal.removeEventListener("abort",abort)
        cleanup?.()
        if(alarm){alarm.cancel();await waiting}
    }
}

// Evaluate each event independently. A listener must return immediately
// so a pending condition cannot block another match or its own teardown.
// Use one shared result even when a local listener and a bounded journal
// reader are both involved.
function __chEventMatches(active,predicate,dialog=false){
    let finish,fail,done=false,pending=0
    const ready=new Promise((ok,no)=>{finish=ok;fail=no})
    const live=()=>active()&&!done
    function reject(error){
        if(!live())return
        done=true
        fail(error)
    }
    function candidate(value,result){
        if(!live())return
        const accept=matches=>{
            if(!matches || !live())return
            done=true
            if(dialog)value._observed=true
            finish(result)
        }
        try{
            const matches=predicate?predicate(value):true
            if(typeof matches?.then!=="function")return accept(matches)
            // Bound outstanding predicates to one journal's worth
            // of entries even if the page continually produces more.
            Promise.resolve(matches).then(
                ok=>{pending--;accept(ok)},
                error=>{pending--;reject(error)}
            )
            if(++pending>2048)reject(new Error("Too many pending event predicates"))
        }catch(error){reject(error)}
    }
    return {candidate,live,reject,ready,pending:()=>pending}
}

// Local subscriptions need no polling. Objects with a native event queue
// supply a bounded read so other commands can deliver the awaited event.
// Remove the exact listener even when the predicate fails or never resolves.
function __chListen(owner,name,opts,ms,delay,pump){
    const predicate=typeof opts==="function"?opts:opts.predicate
    let receive
    return __chEventWait(name,opts,ms,delay,async(active,end)=>{
        const {ready,live,candidate,reject}=__chEventMatches(active,predicate)
        receive=value=>candidate(value,value)
        owner.on(name,receive)
        if(pump){
            const read=async()=>{
                while(live())await pump(Math.max(0,end-Date.now()),live)
            }
            read().catch(reject)
        }
        return ready
    },()=>{if(receive)owner.off(name,receive)})
}

// A listener can outlive the command that published its event. Keep the
// original rejection available to a waiting remover, while the event
// dispatcher reports only failures that no remover has taken over.
function __chListenerTasks(){
    const pending=new Set()
    return {
        track(name,result){
            if(typeof result?.then!=="function")return
            const item={name,promise:Promise.resolve(result),observed:false}
            pending.add(item)
            return item.promise.then(
                ()=>{pending.delete(item)},
                error=>{pending.delete(item);if(!item.observed)throw error}
            )
        },
        removed(owner,name,options){
            if(!options)return owner
            const wait=options.behavior==="wait"
            if(!wait && options.behavior!=="ignoreErrors")return Promise.resolve()
            const selected=[]
            for(const item of pending){
                if(name!==undefined && item.name!==name)continue
                item.observed=true
                if(wait)selected.push(item.promise)
            }
            return wait?Promise.all(selected).then(()=>{}):Promise.resolve()
        }
    }
}

// An event can resolve a user promise when no more page commands
// follow. One scheduler per run or workflow shares the idle read among
// all subscriptions. Foreground operations already drain their journals.
// Keep idle reads bounded so a newly issued gesture can take the host.
function __chEventLoop(){
    const live=new Set(),starting=new Set()
    let busy=0,alarm,reading,finished=false
    async function request(promise){
        busy++
        try{return await promise}
        finally{busy--;schedule()}
    }
    function schedule(){
        if(finished || !live.size || busy || alarm || reading)return
        alarm=__chDeadline()
        alarm.wait(32).then(()=>{
            alarm=undefined
            if(finished || busy || !live.size)return
            reading=pump().finally(()=>{reading=undefined;schedule()})
        })
    }
    async function pump(){
        // Spend one wait budget across the entire group. Additional
        // listeners read the events accumulated during the same wait.
        let waitMs=80
        for(const events of Array.from(live)){
            if(finished || busy)break
            if(!events.listening()){live.delete(events);continue}
            try{
                await events.before()
                if(!finished && events.listening()){
                    await events.after(waitMs)
                    waitMs=0
                }
            }catch(error){
                events.failed(error)
                live.delete(events)
            }
        }
    }
    async function finish(){
        finished=true
        live.clear()
        alarm?.cancel()
        __chTransports.delete(finish)
        if(starting.size)await Promise.all(Array.from(starting))
        if(reading)await reading
    }
    return {request,finish,watch(events){
        if(finished)return
        __chTransports.add(finish)
        live.add(events)
        // Reserve the cursor at registration. A timer on the page can
        // fire well before the first idle wait begins.
        const ready=events.before().catch(events.failed).finally(()=>starting.delete(ready))
        starting.add(ready)
        schedule()
    }}
}

// Each subscription owns a cursor. Explicit waits register before returning
// their promise. The bounded wait yields to other queued host operations,
// including the click or navigation that will produce the next event.
function __chEmitter(owner, command, decode, wide, timeout, delay, untilClose=new Set(),loop) {
    const listeners=new Map()
    const tasks=__chListenerTasks()
    let lastDialog=0,waitingForDialog=0,failure
    function checkFailure(){
        if(!failure)return
        const {error}=failure
        failure=undefined
        throw error
    }
    // Browser and context teardown can finish after the native object
    // disappears. These notifications originate in the owning script
    // and never require a command on a closed transport.
    const local=name=>!command || name==="error" || (wide && (name==="close" || name==="beforeclose"))
    const active=()=>!!failure || Array.from(listeners.keys()).some(name=>!local(name))
    let cursor,arming,dispatching=false,choosers=false,webmcp=false,ended=false
    // On a connected page the peer must intercept the file dialog
    // before the gesture which opens it. Claim it only for this run.
    const start=async name=>{
        const enable=!wide && (name==="filechooser" || listeners.has("filechooser"))
        const tools=!wide && (name==="webmcptoolsupdated" || listeners.has("webmcptoolsupdated"))
        const flags=enable?{_fileChooser:true,_handles:true}:{}
        if(tools){flags._webmcp=true;flags._handles=true}
        const after=await command("event-cursor",flags)
        if(tools)webmcp=true
        if(enable)choosers=true
        return after
    }
    const add=(name,fn,once,first)=>{
        if (typeof fn!=="function") throw new TypeError("Expected an event listener")
        const group=listeners.get(name)||[]
        const item={fn,once}
        if(first)group.unshift(item)
        else group.push(item)
        listeners.set(name,group)
        if(loop && !local(name))loop.watch(subscription)
        return owner
    }
    owner.on=owner.addListener=(name,fn)=>add(name,fn,false,false)
    owner.once=(name,fn)=>add(name,fn,true,false)
    owner.prependOnceListener=(name,fn)=>add(name,fn,true,true)
    owner.prependListener=(name,fn)=>add(name,fn,false,true)
    owner.removeListener=owner.off=(name,fn)=>{
        const group=listeners.get(name)
        if (group) {
            for(let i=group.length-1;i>=0;i--) if(group[i].fn===fn){group.splice(i,1);break}
            if(!group.length)listeners.delete(name)
        }
        if(!listeners.size)cursor=undefined
        return owner
    }
    owner.removeAllListeners=(name,options)=>{
        if(name===undefined)listeners.clear()
        else listeners.delete(name)
        if(!listeners.size)cursor=undefined
        return tasks.removed(owner,name,options)
    }
    owner.listenerCount=name=>listeners.get(name)?.length??0
    owner.listeners=name=>(listeners.get(name)||[]).map(item=>item.fn)
    owner.eventNames=()=>Array.from(listeners.keys())
    owner.waitForEvent=(name,opts={})=>wait(name,opts)
    // A closed transport cannot deliver more journal entries. The
    // interpreter can still be awaiting an asynchronous predicate, so
    // local teardown must also settle these waits without another read.
    // Closing a context destroys its native journal before the final
    // notifications can be read. Keep close predicates alive for those
    // local notifications, then reject any that did not match.
    const closingWaits=new Set()
    let closingError
    function cancel(reason,teardown=false){
        if(!untilClose.size && !teardown)return
        const error=new Error("Target page, context or browser has been closed"+(reason?": "+reason:""))
        if(teardown)closingError??=error
        for(const reject of untilClose)reject(error)
    }
    async function wait(name,opts,initial,navigation,terminal){
        const predicate=typeof opts==="function"?opts:opts.predicate
        const ms=opts.timeout??timeout()??30000
        if(local(name))return __chListen(owner,name,opts,ms,delay)
        let dialog=false,closingWait
        const onClose=wide?name==="pageclose":name==="close"
        return __chEventWait(name,opts,ms,delay,async(active,end)=>{
            // Accepting an unload prompt may already have retired the tab.
            if(!wide && name==="close" && owner.isClosed()){
                if(!predicate || await predicate(owner))return owner
                throw new Error("Page was closed")
            }
            if(name==="dialog"){dialog=true;waitingForDialog++}
            // A single cursor orders matches and terminal events.
            const {ready,live,candidate,pending,reject}=__chEventMatches(active,predicate,dialog)
            if(onClose){
                closingWait={candidate,reject}
                closingWaits.add(closingWait)
            }
            const read=async()=>{
                let after=await start(name)
                if(initial && live()){
                    const frame=initial()
                    candidate({frame,url:frame.url()},null)
                }
                while(live() && !(onClose && closingError)){
                    const waitMs=Math.max(0,Math.min(200,end-Date.now()))
                    const batch=await command("events",{event:name,after,waitMs,contextWide:wide,_console:name==="console",_terminal:true})
                    after=batch.cursor
                    for(const row of batch.events){
                        if(!live())return
                        if(row.event!==name){
                            if(!wide && row.event==="crash")throw new Error("Page crashed")
                            if(!wide && row.event==="close")throw new Error("Target page, context or browser has been closed")
                            if(navigation && row.event==="navigationfailed" &&
                                row.data.id===(owner._frameId()??owner.mainFrame()._frameId()))
                                throw new Error("Navigation failed: "+row.data.error)
                            if(navigation && row.event==="framedetached" &&
                                owner._frameId() && (row.data.id??row.data.frameId)===owner._frameId())
                                throw new Error("Navigating frame was detached")
                            terminal?.(row)
                            continue
                        }
                        const value=await decode(row)
                        if(!live())return
                        // The live Frame may already show a later URL.
                        // Only navigation matching uses the frozen event
                        // URL. Public listeners still get the live object.
                        if(navigation)candidate({frame:value,url:row.data.url},row.data.sameDocument?null:row.data.loaderId)
                        else candidate(value,value)
                        // An already fulfilled predicate gets its turn
                        // before a later terminal event in the same batch.
                        if(pending())await Promise.resolve()
                    }
                }
            }
            read().catch(error=>{if(!onClose || !closingError)reject(error)})
            return ready
        },()=>{
            if(dialog)waitingForDialog--
            if(closingWait)closingWaits.delete(closingWait)
        },onClose?undefined:untilClose)
    }
    async function emit(name,value) {
        // A blocking prompt can be delivered by the in-flight operation
        // first. Do not invoke its listeners again on the journal pass.
        if(name==="dialog"){
            if(value._id<=lastDialog)return
            lastDialog=value._id
        }
        if(closingError && closingWaits.size){
            if(name===(wide?"pageclose":"close")){
                for(const waiter of closingWaits)waiter.candidate(value,value)
            }
            if(wide && name==="close")for(const waiter of closingWaits)waiter.reject(closingError)
        }
        const group=listeners.get(name)
        if(!group)return
        // Prompts and file pickers need a decision before their suspended
        // gesture resumes. Other events must let the emitting action return
        // even if a handler is awaiting a later command on this same page.
        const blocking=name==="dialog" || name==="filechooser" || name==="beforeclose" || !command
        const report=async error=>{
            if(name==="error" || !listeners.has("error"))throw error
            await emit("error",error)
        }
        for(const item of group.slice()){
            if(item.once) {
                const index=group.indexOf(item)
                if(index!==-1)group.splice(index,1)
                if(!group.length && listeners.get(name)===group)listeners.delete(name)
            }
            try{
                const running=tasks.track(name,item.fn(value))
                if(!running)continue
                if(blocking)await running
                else running.catch(report).catch(error=>{failure??={error}})
            }catch(error){await report(error)}
        }
    }
    const subscription={
        active,cancel,
        listening:()=>!ended && !closingError && !owner.isClosed() && !failure && active(),
        failed:error=>{if(!owner.isClosed() && !closingError)failure??={error}},
        child:(name,opts,terminal)=>wait(name,opts,null,false,terminal),
        navigation:(opts,initial)=>wait("framenavigated",opts,initial,true),
        wantsDialog:()=>waitingForDialog>0 || listeners.has("dialog"),
        emit,
        async before() {
            checkFailure()
            if(arming)await arming
            if(active() && !dispatching && (cursor===undefined || (!wide && !choosers && listeners.has("filechooser")) ||
                (!wide && !webmcp && listeners.has("webmcptoolsupdated")))){
                arming=start().then(next=>{
                    if(cursor===undefined && active())cursor=next
                }).finally(()=>{arming=undefined})
                await arming
            }
        },
        async after(waitMs=0) {
            checkFailure()
            if(!active() || cursor===undefined || dispatching || ended)return
            dispatching=true
            try{
                for(;;){
                    const batch=await command("events",{after:cursor,waitMs,contextWide:wide,_console:listeners.has("console")})
                    waitMs=0
                    cursor=batch.cursor
                    for(const row of batch.events){
                        if(!wide && row.event==="close")ended=true
                        // The page may have been dismissed by a sibling,
                        // even if only console messages were requested.
                        if((!wide && row.event==="close") || listeners.has(row.event))await emit(row.event,await decode(row))
                    }
                    if(ended || !batch.more || !listeners.size || cursor===undefined)break
                }
            }finally{
                dispatching=false
                if(!listeners.size)cursor=undefined
            }
            checkFailure()
        }
    }
    return subscription
}

// Keep capture arrays and regexp execution in this interpreter. Rust
// normalizes both strings and URL component dictionaries, including
// relative inputs, host names and default ports, before matching.
function __chURLPatternType(){
    const parts=["protocol","username","password","hostname","port","pathname","search","hash"]
    const compiled=new WeakMap()
    function parse(input,base,options){
        if(input instanceof URL)input=input.href
        else if(input && typeof input==="object"){
            const init={}
            for(const field of [...parts,"baseURL"]){
                if(input[field]!==undefined)init[field]=String(input[field])
            }
            input=init
        }else input=String(input)
        try{return __chURLParts(JSON.stringify([input,base,options]))}
        catch(error){throw new TypeError(error.message??String(error))}
    }
    return class URLPattern {
        constructor(input={},base,options={}){
            if(base && typeof base==="object" && !(base instanceof URL)){options=base;base=undefined}
            if(base!==undefined)base=String(base)
            const insensitive=!!options?.ignoreCase
            const parsed=parse(input,base,insensitive)
            const rules=[]
            for(const name of parts){
                const field=parsed[name]
                Object.defineProperty(this,name,{value:field.patternString,enumerable:true})
                rules.push({name,re:new RegExp(field.regexpString,insensitive?"iu":"u"),keys:field.groupNameList})
            }
            Object.defineProperty(this,"hasRegExpGroups",{value:parsed.hasRegexpGroups,enumerable:true})
            compiled.set(this,rules)
        }
        exec(input={},base){
            if(base!==undefined)base=String(base)
            const data=parse(input,base,null)
            if(!data)return null
            const output={inputs:base===undefined?[input]:[input,base]}
            for(const {name,re,keys} of compiled.get(this)){
                const match=re.exec(data[name])
                if(!match)return null
                // A pattern may name a group "constructor" or "__proto__".
                // Captures are data and must never affect object inheritance.
                const groups=Object.create(null)
                keys.forEach((key,index)=>{groups[key]=match[index+1]})
                output[name]={input:data[name],groups}
            }
            return output
        }
        test(input={},base){
            const data=parse(input,base,null)
            return !!data && compiled.get(this).every(({name,re})=>re.test(data[name]))
        }
    }
}

// Request and response predicates receive their rich objects. A navigation
// predicate instead receives the committed URL of the matching frame.
function __chMatchURL(expected,base,asURL=false,socket=false) {
    if(expected instanceof URLPattern)return value=>expected.test(value.url())
    if(typeof expected==="function")return asURL?value=>expected(new URL(value.url())):expected
    if(expected==null||expected==="")return ()=>true
    const re=expected instanceof RegExp?expected:new RegExp(__chURLGlob(String(expected),base,socket))
    return row=>{re.lastIndex=0;return re.test(row.url())}
}

function __chBytes(value) {
    // The interpreter supplies Buffer as a Uint8Array subclass. Decode
    // large frames as typed bytes first, outside the JS array length cap.
    if(typeof value==="string")return Buffer.from(new TextEncoder().encode(value))
    const data=value?.base64??""
    return data.length<=262144?Buffer.from(data,"base64"):Buffer.from(Uint8Array.fromBase64(data))
}

// Read on demand. A stream owns its own offset, so consuming a second
// stream or saving a copy cannot change the first reader's next chunk.
function __chDownload(page,data,command){
    const id=data.id
    const api={
        page:()=>page,url:()=>data.url,suggestedFilename:()=>data.suggestedFilename,id:()=>id,
        async saveAs(path){await command("download-save",{id,path})},
        path:()=>command("download-path",{id}),
        async failure(){
            const row=await command("download",{id})
            return row.state==="completed"?null:row.state
        },
        async delete(){await command("download-delete",{id})},
        async cancel(){await command("download-cancel",{id})},
        async createReadStream(){
            await api.path()
            let offset=0,closed=false,busy=false
            const stream={
                get closed(){return closed},
                async read(length=131072){
                    if(closed)return null
                    if(busy)throw new Error("A download read is already in progress")
                    busy=true
                    try{
                        const chunk=await command("download-read",{id,offset,length})
                        if(closed)return null
                        const bytes=__chBytes(chunk)
                        offset+=bytes.length
                        closed=chunk.end
                        return bytes.length?bytes:null
                    }finally{busy=false}
                },
                destroy(){closed=true},
                [Symbol.asyncIterator](){return stream},
                async next(){
                    const value=await stream.read()
                    return value===null?{done:true}:{done:false,value}
                },
                async return(){stream.destroy();return {done:true}}
            }
            return stream
        }
    }
    return api
}

function __chHeaders(get,load) {
    // The inexpensive snapshot can omit headers supplied by the
    // browser. Resolve the original list only when explicitly requested.
    const snapshot=()=>Object.entries(get()||{}).flatMap(([name,text])=>String(text).split("\n").map(value=>({name,value})))
    let reading
    const actual=()=>reading??=(load?load():Promise.resolve(snapshot()))
    const values=(rows,name)=>rows.filter(row=>row.name.toLowerCase()===name.toLowerCase()).map(row=>row.value)
    const join=(name,items)=>items.join(name.toLowerCase()==="set-cookie"?"\n":", ")
    function map(rows){
        const buckets=new Map()
        for(const row of rows){
            const name=row.name.toLowerCase()
            if(!buckets.has(name))buckets.set(name,[])
            buckets.get(name).push(row.value)
        }
        return Object.fromEntries([...buckets].map(([key,items])=>[key,join(key,items)]))
    }
    return {
        headers:()=>map(snapshot()),
        allHeaders:async()=>map(await actual()),
        headersArray:async()=>(await actual()).map(({name,value})=>({name,value})),
        async headerValue(name){
            const items=values(await actual(),name)
            return items.length?join(name,items):null
        },
        headerValues:async name=>values(await actual(),name)
    }
}

// A request and its response share identity across callbacks. Updating
// metadata after completion does not change the original request object.
function __chTraffic(page,command,intercepted=false) {
    const seen=new Map()
    function pair(data) {
        if(!data || data.index==null)return null
        const index=data.index
        const previous=seen.get(data.redirectedFrom)
        if(previous)previous.data.redirectedTo=index
        if(seen.has(index)){
            const entry=seen.get(index)
            Object.assign(entry.data,data)
            return entry
        }
        async function refresh(until) {
            Object.assign(data,await command("request-metadata",{index,until}))
            return data
        }
        const details=(detail,until)=>command("request-metadata",{index,detail,until})
        // A route can be paused before the network journal sees its
        // request. Its header overrides belong to that handler alone.
        const request={
            ...__chHeaders(()=>data.requestHeaders,intercepted?null:async()=>(await details("rawRequestHeaders")).headers),
            url:()=>data.url,method:()=>data.method,
            resourceType:()=>String(data.resourceType||"other").toLowerCase(),
            postData:()=>data.requestBody??null,
            postDataBuffer:()=>data.requestBodyBase64?__chBytes({base64:data.requestBodyBase64}):data.requestBody==null?null:__chBytes(data.requestBody),
            postDataJSON:()=>{
                if(data.requestBody==null)return null
                if(request.headers()["content-type"]?.includes("application/x-www-form-urlencoded"))
                    return Object.fromEntries(new URLSearchParams(data.requestBody))
                return JSON.parse(data.requestBody)
            },
            isNavigationRequest:()=>data.resourceType==="Document",
            failure:()=>data.failure?{errorText:data.failure}:null,
            frame:()=>page._resolveFrame?.(data.frameId)??page.mainFrame(),
            serviceWorker:()=>page._serviceWorker??null,
            timing:()=>({...data.timing,startTime:data.time*1000,responseEnd:data.duration??-1}),
            async sizes(){
                if(!await request.response())throw new Error("Unable to fetch sizes for failed request")
                return (await details("sizes","finished")).sizes
            },
            redirectedFrom:()=>seen.get(data.redirectedFrom)?.request??null,
            redirectedTo:()=>seen.get(data.redirectedTo)?.request??null,
            existingResponse:()=>data.status?response:null,
            async response(){if(!data.status && !data.failure)await refresh("response");return data.status?response:null}
        }
        const response={
            ...__chHeaders(()=>data.responseHeaders,async()=>(await details("rawResponseHeaders")).headers),
            url:request.url,request:()=>request,frame:request.frame,
            status:()=>data.status,statusText:()=>data.statusText||"",ok:()=>data.status>=200 && data.status<300,
            fromServiceWorker:()=>!!data.fromServiceWorker,
            serverAddr:async()=>(await details("serverAddr")).value??null,
            securityDetails:async()=>(await details("securityDetails")).value??null,
            httpVersion:async()=>(await details("httpVersion","finished")).value,
            async finished(){if(!data.finished)await refresh("finished");return data.failure?new Error(data.failure):null},
            async body(){
                const error=await response.finished()
                if(error)throw error
                return __chBytes(await command("response-body",{index}))
            },
            async text(){return new TextDecoder().decode(await response.body())},
            async json(){return JSON.parse(await response.text())}
        }
        const entry={request,response,data}
        if(seen.size>=512)seen.delete(seen.keys().next().value)
        seen.set(index,entry)
        return entry
    }
    // A navigation result may be the first observed object in a
    // redirect chain if the script has no request listeners. Resolve
    // predecessors before exposing synchronous redirectedFrom()/To().
    pair.navigation=async data=>{
        if(!data?.status)return null
        const chain=[data]
        let index=data.redirectedFrom
        while(index!=null && !seen.has(index) && chain.length<32){
            const previous=await command("request-metadata",{index})
            chain.push(previous)
            index=previous.redirectedFrom
        }
        while(chain.length>1)pair(chain.pop())
        return pair(data)?.response??null
    }
    return pair
}

// The continuation stays with Rust. A callback can close over script
// variables but can answer a particular intercepted request only once.
async function __chRoute(fn,request,answer,predicate,entry) {
    const {owner}=entry
    let done
    function finish(decision,params={}){
        if(done)throw new Error("Route already handled")
        const options={...params}
        if(options.response!==undefined){
            if(!options.response?._apiResponse)throw new TypeError("Expected an APIResponse")
            options.responseId=options.response._apiResponse
            delete options.response
        }
        if(options.headers){
            const headers={},removed=[]
            for(const [name,value] of Object.entries(options.headers)){
                if(value===undefined || value===null)removed.push(name)
                else headers[name]=String(value)
            }
            options.headers=headers
            if(removed.length)options.removeHeaders=removed
        }
        if(options.body instanceof Uint8Array){
            options.bodyBase64=__chBase64(options.body)
            delete options.body
        }
        if(options.postData instanceof Uint8Array){
            options.postDataBase64=__chBase64(options.postData)
            delete options.postData
        }
        if(["body","bodyBase64","json","path"].filter(k=>options[k]!==undefined).length>1)
            throw new Error("Choose one of path, body or json")
        // Rust validates a decision before it consumes the ticket. A
        // failed read or invalid argument can still be corrected.
        done=answer(decision,options).catch(error=>{done=undefined;throw error})
        return done
    }
    const route={request:()=>request,continue:opts=>finish("continue",opts),
        fetch:opts=>{if(done)throw new Error("Route already handled");return owner.request.fetch(request,opts)},
        fulfill:opts=>finish("fulfill",opts),fallback:opts=>finish("fallback",opts),
        redirectNavigation:url=>finish("redirect-navigation",{url:String(url)}),
        _redirectNavigationRequest:url=>route.redirectNavigation(url),
        abort:(errorCode="failed")=>finish("abort",{errorCode})}
    try{
        if(predicate && !await predicate(new URL(request.url())))return await route.fallback()
        await fn(route,request)
        if(!done)throw new Error("Route handler returned without a decision")
        return await done
    }catch(error){
        if(entry.ignoreErrors){
            if(done)try{await done}catch{}
            if(!done)try{await route.fallback()}catch{}
            return
        }
        if(!owner.listenerCount("error"))throw error
        // Failure before a decision aborts this request. A handler
        // throwing after fulfill or fallback cannot revoke that reply.
        if(done)try{await done}catch{}
        if(!done)await route.abort()
        await owner._events.emit("error",error)
    }
}

// Subordinate objects use their page's cursor, so a worker or socket
// listener sees the same ordering as a listener on the enclosing page.
function __chChildEvents(owner,parent,aliases,belongs,convert=(_,v)=>v,terminal){
    const listeners=[]
    const tasks=__chListenerTasks()
    function remove(entry){
        parent.off(entry.event,entry.wrap)
        const index=listeners.indexOf(entry)
        if(index>=0)listeners.splice(index,1)
    }
    function add(name,fn,once,first){
        if(typeof fn!=="function")throw new TypeError("Expected an event listener")
        const event=Object.hasOwn(aliases,name)?aliases[name]:name
        const item={name,event,fn,wrap:async value=>{
            if(!belongs(name,value))return
            if(once)remove(item)
            await tasks.track(name,fn(convert(name,value)))
        }}
        // A nonmatching event from a sibling must not consume a once
        // subscription. Apply ordering at both the parent and child.
        if(first){parent.prependListener(event,item.wrap);listeners.unshift(item)}
        else{parent.on(event,item.wrap);listeners.push(item)}
        return owner
    }
    owner.on=owner.addListener=(name,fn)=>add(name,fn,false)
    owner.once=(name,fn)=>add(name,fn,true)
    owner.prependListener=(name,fn)=>add(name,fn,false,true)
    owner.prependOnceListener=(name,fn)=>add(name,fn,true,true)
    owner.listeners=name=>listeners.filter(item=>item.name===name).map(item=>item.fn)
    owner.listenerCount=name=>owner.listeners(name).length
    owner.eventNames=()=>Array.from(new Set(listeners.map(item=>item.name)))
    owner.off=owner.removeListener=(name,fn)=>{
        const item=listeners.slice().reverse().find(i=>i.fn===fn && i.name===name)
        if(item)remove(item)
        return owner
    }
    owner.removeAllListeners=(name,options)=>{
        for(const item of listeners.slice())if(name===undefined||item.name===name)remove(item)
        return tasks.removed(owner,name,options)
    }
    owner.waitForEvent=async(name,options={})=>{
        const predicate=typeof options==="function"?options:options.predicate
        const event=Object.hasOwn(aliases,name)?aliases[name]:name
        const data=await parent._events.child(event,{timeout:options.timeout,signal:options.signal,
            predicate:async event=>belongs(name,event)&&(!predicate||await predicate(convert(name,event)))},terminal)
        return convert(name,data)
    }
}
