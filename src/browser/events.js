// Each subscription owns a cursor. Explicit waits register before returning
// their promise. The bounded wait yields to other queued host operations,
// including the click or navigation that will produce the next event.
function __chEmitter(owner, command, decode, wide, timeout, delay) {
    const listeners=new Map()
    let lastDialog=0,waitingForDialog=0
    // Browser and context teardown can finish after the native object
    // disappears. These notifications originate in the owning script
    // and never require a command on a closed transport.
    const local=name=>!command || name==="error" || (wide && name==="close")
    const active=()=>Array.from(listeners.keys()).some(name=>!local(name))
    let cursor,dispatching=false
    const add=(name,fn,once,first)=>{
        if (typeof fn!=="function") throw new TypeError("Expected an event listener")
        const group=listeners.get(name)||[]
        const item={fn,once}
        if(first)group.unshift(item)
        else group.push(item)
        listeners.set(name,group)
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
    owner.removeAllListeners=async name=>{
        if(name===undefined)listeners.clear()
        else listeners.delete(name)
        if(!listeners.size)cursor=undefined
        return owner
    }
    owner.listenerCount=name=>listeners.get(name)?.length??0
    owner.listeners=name=>(listeners.get(name)||[]).map(item=>item.fn)
    owner.eventNames=()=>Array.from(listeners.keys())
    owner.waitForEvent=async(name,opts={})=>{
        const predicate=typeof opts==="function"?opts:opts.predicate
        const ms=opts.timeout??timeout()??30000
        const end=ms===0?Infinity:Date.now()+ms
        if(local(name)){
            let accept
            const ready=new Promise((yes,no)=>{
                accept=async value=>{
                    try{if(!predicate || await predicate(value))yes(value)}catch(error){no(error)}
                }
                owner.on(name,accept)
            })
            const alarm=delay()
            const waiting=ms?alarm.wait(ms):null
            try{
                if(!ms)return await ready
                return await Promise.race([ready,waiting.then(()=>{throw new Error("Timed out waiting for "+name)})])
            }finally{
                owner.off(name,accept)
                alarm.cancel()
                if(waiting)await waiting
            }
        }
        if(name==="dialog")waitingForDialog++
        try{
            let after=await command("event-cursor",{})
            for(;;){
                const waitMs=Math.max(0,Math.min(200,end-Date.now()))
                const batch=await command("events",{event:name,after,waitMs,contextWide:wide})
                after=batch.cursor
                for(const row of batch.events){
                    const value=await decode(row)
                    if(!predicate || await predicate(value)){
                        if(name==="dialog")value._observed=true
                        return value
                    }
                }
                if(!batch.more && Date.now()>=end)throw new Error("Timed out waiting for "+name)
            }
        }finally{if(name==="dialog")waitingForDialog--}
    }
    async function emit(name,value) {
        // A blocking prompt can be delivered by the in-flight operation
        // first. Do not invoke its listeners again on the journal pass.
        if(name==="dialog"){
            if(value._id<=lastDialog)return
            lastDialog=value._id
        }
        const group=listeners.get(name)
        if(!group)return
        for(const item of group.slice()){
            if(item.once) {
                const index=group.indexOf(item)
                if(index!==-1)group.splice(index,1)
                if(!group.length)listeners.delete(name)
            }
            try{await item.fn(value)}catch(error){
                if(name==="error" || !listeners.has("error"))throw error
                await emit("error",error)
            }
        }
    }
    return {
        active,
        wantsDialog:()=>waitingForDialog>0 || listeners.has("dialog"),
        emit,
        async before() {
            if(active() && cursor===undefined && !dispatching)
                cursor=await command("event-cursor",{})
        },
        async after() {
            if(!active() || cursor===undefined || dispatching)return
            dispatching=true
            try{
                for(;;){
                    const batch=await command("events",{after:cursor,contextWide:wide})
                    cursor=batch.cursor
                    for(const row of batch.events){
                        if(listeners.has(row.event))await emit(row.event,await decode(row))
                    }
                    if(!batch.more || !listeners.size || cursor===undefined)break
                }
            }finally{
                dispatching=false
                if(!listeners.size)cursor=undefined
            }
        }
    }
}

// Format script source as text. User-facing names and selector strings
// are quoted data, including line breaks and single quotes.
function __chLocatorText(frames,steps) {
    const quote=value=>"'"+JSON.stringify(value).slice(1,-1).replace(/\\"/g,'"').replace(/'/g,"\\'").replace(/\u2028/g,"\\u2028").replace(/\u2029/g,"\\u2029")+"'"
    function print(value){
        if(typeof value==="string")return quote(value)
        if(value?.regex!==undefined)return "new RegExp("+quote(value.regex)+", "+quote(value.flags||"")+")"
        return JSON.stringify(value)
    }
    function render({by,value,options={},engine}){
        if(by==="css")return "locator("+quote(value)+")"
        if(by==="xpath")return "locator("+quote("xpath="+value)+")"
        if(by==="nth")return value===0?"first()":value===-1?"last()":"nth("+value+")"
        if(by==="custom")return "locator("+quote(engine+"="+value)+")"
        if(["role","text","testId","placeholder","label","title","altText","ref"].includes(by)){
            const keys=Object.keys(options).filter(k=>k!=="attribute" && /^[A-Za-z]+$/.test(k) && options[k]!==undefined)
            const args=keys.map(k=>k+": "+print(options[k]))
            return "getBy"+by[0].toUpperCase()+by.slice(1)+"("+print(value)+(args.length?", { "+args.join(", ")+" }":"")+")"
        }
        if(by==="and" || by==="or" || by==="within")return by+"("+value.map(render).join(".")+")"
        return by==="filter"?"filter("+print(value)+")":"locator("+print([{by,value}])+")"
    }
    return [...frames.map(path=>path.map(render).join(".")+".contentFrame()"),...steps.map(render)].join(".")
}

function __chMatchURL(expected) {
    if(typeof expected==="function")return expected
    if(expected instanceof RegExp)return value=>{expected.lastIndex=0;return expected.test(value.url())}
    let pattern="^",group=0
    const value=String(expected)
    for(let i=0;i<value.length;i++){
        const c=value[i]
        if(c==="*" && value[i+1]==="*"){i++;pattern+=".*"}
        else if(c==="*")pattern+="[^/]*"
        else if(c==="{"){pattern+="(?:";group++}
        else if(c==="}" && group){pattern+=")";group--}
        else if(c==="," && group)pattern+="|"
        else pattern+="\\.^$+?()[]|".includes(c)?"\\"+c:c
    }
    const re=new RegExp(pattern+"$")
    return row=>re.test(row.url())
}

function __chBytes(value) {
    if(typeof value==="string")return new TextEncoder().encode(value)
    return Uint8Array.fromBase64(value?.base64??"")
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

function __chHeaders(get) {
    function values() {
        const out={}
        for(const [key,value] of Object.entries(get()||{}))out[key.toLowerCase()]=String(value)
        return out
    }
    return {
        headers:values,allHeaders:async()=>values(),
        headersArray:async()=>Object.entries(get()||{}).flatMap(([name,text])=>String(text).split("\n").map(value=>({name,value}))),
        headerValue:async name=>values()[name.toLowerCase()]??null,
        headerValues:async name=>values()[name.toLowerCase()]?.split("\n")??[]
    }
}

// A request and its response share identity across callbacks. Updating
// metadata after completion does not change the original request object.
function __chTraffic(page,command) {
    const seen=new Map()
    function pair(data) {
        if(!data || data.index==null)return null
        const index=data.index
        if(seen.has(index)){
            const entry=seen.get(index)
            Object.assign(entry.data,data)
            return entry
        }
        async function refresh(until) {
            Object.assign(data,await command("request-metadata",{index,until}))
            return data
        }
        const request={
            ...__chHeaders(()=>data.requestHeaders),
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
            serviceWorker:()=>page._worker?.(data.workerId)??null,
            timing:()=>({...data.timing,startTime:data.time*1000,responseEnd:data.duration??-1}),
            async sizes(){
                const row=await refresh("finished")
                const headerBytes=fields=>Object.entries(fields||{}).reduce((n,[key,value])=>n+key.length+String(value).length+4,2)
                return {requestBodySize:request.postDataBuffer()?.length??0,requestHeadersSize:headerBytes(row.requestHeaders),
                    responseBodySize:row.bytes??0,responseHeadersSize:headerBytes(row.responseHeaders)}
            },
            redirectedFrom:()=>seen.get(data.redirectedFrom)?.request??null,
            redirectedTo:()=>seen.get(data.redirectedTo)?.request??null,
            existingResponse:()=>data.status?response:null,
            async response(){if(!data.status && !data.failure)await refresh("response");return data.status?response:null}
        }
        const response={
            ...__chHeaders(()=>data.responseHeaders),
            url:request.url,request:()=>request,frame:request.frame,
            status:()=>data.status,statusText:()=>data.statusText||"",ok:()=>data.status>=200 && data.status<300,
            fromServiceWorker:()=>!!data.fromServiceWorker,
            serverAddr:async()=>data.address?{ipAddress:data.address,port:data.port}:null,
            securityDetails:async()=>data.securityDetails??null,
            httpVersion:()=>data.protocol,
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
    return pair
}

// The continuation stays with Rust. A callback can close over script
// variables but can answer a particular intercepted request only once.
async function __chRoute(fn,request,answer,predicate,owner) {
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
        abort:(errorCode="failed")=>finish("abort",{errorCode})}
    try{
        if(predicate && !await predicate(new URL(request.url())))return await route.fallback()
        await fn(route,request)
        if(!done)throw new Error("Route handler returned without a decision")
        return await done
    }catch(error){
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
function __chChildEvents(owner,parent,aliases,belongs,convert=(_,v)=>v){
    const listeners=[]
    function remove(entry){
        parent.off(entry.event,entry.wrap)
        const index=listeners.indexOf(entry)
        if(index>=0)listeners.splice(index,1)
    }
    function add(name,fn,once){
        const event=aliases[name]??name
        const item={name,event,fn,wrap:async value=>{
            if(!belongs(name,value))return
            if(once)remove(item)
            await fn(convert(name,value))
        }}
        parent.on(event,item.wrap)
        listeners.push(item)
        return owner
    }
    owner.on=owner.addListener=(name,fn)=>add(name,fn,false)
    owner.once=(name,fn)=>add(name,fn,true)
    owner.off=owner.removeListener=(name,fn)=>{
        const item=listeners.slice().reverse().find(i=>i.fn===fn && i.name===name)
        if(item)remove(item)
        return owner
    }
    owner.removeAllListeners=async name=>{
        for(const item of listeners.slice())if(name===undefined||item.name===name)remove(item)
        return owner
    }
    owner.waitForEvent=async(name,options={})=>{
        const predicate=typeof options==="function"?options:options.predicate
        const data=await parent.waitForEvent(aliases[name]??name,{timeout:options.timeout,
            predicate:async event=>belongs(name,event)&&(!predicate||await predicate(convert(name,event)))})
        return convert(name,data)
    }
}
