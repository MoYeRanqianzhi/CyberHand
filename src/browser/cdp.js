// CDP clients are per browser and script. Rust owns the actual
// attachments and queues their events separately from page observers.
function __chCDP(send,timeout,delay,errors){
    const clients=new Map()
    const targets=new WeakMap()
    const closed="Target page, context or browser has been closed"
    let dispatching=false
    async function retire(id){
        const client=clients.get(id)
        if(!client)return
        clients.delete(id)
        await client.events.emit("close",client.api)
    }
    // Event callbacks can send more commands. Those commands must
    // complete without recursively dispatching the rest of this batch.
    async function drain(waitMs=0){
        if(dispatching || !clients.size)return
        dispatching=true
        try{
            do{
                const {rows,more}=(await send("cdp-events",{waitMs})).result
                for(const row of rows){
                    const client=clients.get(row.id)
                    if(!client)continue
                    if(row.lost && client.api.eventNames().some(name=>name!=="close"))
                        throw new Error("CDP event queue overflow")
                    for(const event of row.events){
                        if(!clients.has(row.id))break
                        await client.events.emit("event",event)
                        await client.events.emit(event.method,event.params)
                    }
                    if(row.closed)await retire(row.id)
                }
                if(!more)break
                waitMs=0
            }while(clients.size)
        }finally{dispatching=false}
    }
    async function open(context,page){
        let options
        if(context){
            const target=targets.get(page)
            if(!target || page.context()!==context)throw new TypeError("page: expected Page or Frame in this context")
            if(context.isClosed() || page.isDetached())throw new Error(closed)
            options={tab:target.state.tab,context:context.name??"",frameId:target.frame?.id}
        }else options={browserWide:true}
        const id=(await send("cdp-new",options)).result
        const api={
            async send(method,params={},opts={}){
                if(!clients.has(id))throw new Error(closed)
                if(typeof method!=="string" || !params || typeof params!=="object" || Array.isArray(params))
                    throw new TypeError("Expected a CDP method and parameters")
                const ms=opts.timeout??timeout()??0
                if(!Number.isFinite(ms) || ms<0)throw new TypeError("Invalid CDP timeout")
                const signal=opts.signal
                const abort=()=>__chCheckSignal(signal)
                abort()
                try{
                    const row=await send("cdp-send",{identifier:id,method,arguments:params,timeout:Math.ceil(ms)},undefined,signal)
                    abort()
                    return row.result
                }catch(error){
                    abort()
                    if(error.message.includes(closed))await retire(id)
                    if(error.message.includes("Timeout "+Math.ceil(ms)+"ms exceeded"))throw new errors.TimeoutError(error.message)
                    throw error
                }
            },
            async detach(){
                if(!clients.has(id))throw new Error(closed)
                try{await send("cdp-detach",{identifier:id})}
                finally{await retire(id)}
            }
        }
        const events=__chEmitter(api,null,null,false,timeout,delay)
        // A standalone wait has no accompanying user command to drain
        // the queue. Yield regularly so another promise can act or stop.
        api.waitForEvent=async(name,opts={})=>{
            const ms=opts.timeout??timeout()??30000
            const end=ms===0?Infinity:Date.now()+ms
            const test=typeof opts==="function"?opts:opts.predicate
            let found=false,value
            const inspect=async v=>{if(!found && (!test || await test(v))){found=true;value=v}}
            api.on(name,inspect)
            try{
                while(!found){
                    if(!clients.has(id))throw new Error(closed)
                    if(Date.now()>=end)throw new errors.TimeoutError("Timed out waiting for "+name)
                    if(dispatching)await delay(1)
                    else await drain(Math.min(100,end-Date.now()))
                }
                return value
            }finally{api.off(name,inspect)}
        }
        clients.set(id,{events,api})
        return api
    }
    // The browser owns one native recorder. Keep its optional output
    // name here so Rust can check it both before recording and when the
    // completed bytes are published. A failed second start cannot change it.
    let tracePath
    async function startTracing(page,opts={}){
        const target=page==null?null:targets.get(page)
        if(page!=null && (!target || target.frame || target.state.closed))
            throw new TypeError("expected a live page from this browser")
        const {screenshots,categories,path}=opts
        await send("cdp-tracing-start",{tab:target?.state.tab,browserWide:!target,screenshots,categories,path})
        tracePath=path
    }
    async function stopTracing(){
        const row=await send("cdp-tracing-stop",{path:tracePath,_bytes:true})
        tracePath=undefined
        const {size,identifier}=row.result
        const data=__chBrowserBuffer(size)
        for(let offset=0;offset<size;){
            const chunk=__chBytes((await send("cdp-tracing-read",{identifier,offset})).result)
            if(!chunk.length)throw new Error("Incomplete Chromium trace")
            data.set(chunk,offset)
            offset+=chunk.length
        }
        data.toString=(encoding="utf8")=>{
            if(encoding==="base64")return data.toBase64()
            return new TextDecoder(encoding).decode(data)
        }
        return data
    }
    return {
        bind:(page,state,frame)=>targets.set(page,{state,frame}),open,drain,startTracing,stopTracing,
        active:()=>clients.size>0,
        async close(){for(const id of Array.from(clients.keys()))await retire(id)}
    }
}

// The adapter owns protocol objects only. It cannot request a host
// socket, bypass an endpoint grant or replace the interpreter's run ID.
// Serialize individual host exchanges, leaving the outer callback loop
// free to run a nested page action after each completed exchange.
function __chCDPTransport(host,stream,lost) {
    let port,failure,disposed=false,tail=Promise.resolve()
    const messages=[]
    function failed(reason){
        if(disposed || failure)return
        failure=new Error(String(reason||"Browser transport closed"))
        lost()
    }
    stream.onmessage=message=>{
        if(disposed || failure)return
        if(!message || typeof message!=="object" || Array.isArray(message))
            return failed("Expected a browser protocol object")
        if(messages.length>=256)return failed("Browser transport queue overflow")
        messages.push(message)
    }
    stream.onclose=failed
    async function dispose(){
        if(disposed)return
        disposed=true
        __chTransports.delete(dispose)
        messages.length=0
        try{await stream.close()}finally{stream.onmessage=stream.onclose=undefined}
    }
    __chTransports.add(dispose)
    async function exchange(request){
        if(disposed)throw failure||new Error("Browser transport closed")
        const {action,session,browserId,_bytes}=request
        const resume={action,session,browserId,_bytes}
        // A final artifact still goes through the host's normal output
        // authorization. Input files were consumed on the first turn.
        if(["pdf","state-save","api-storage-state","screenshot","har-stop","har-save",
            "download-save","tracing-stop","tracing-stop-chunk","cdp-tracing-stop",
            "recording-stop","video-stop","page-video-save"].includes(action)){
            for(const key of ["path","filename","resourcesDir","recordingKind","content"])
                if(request[key]!==undefined)resume[key]=request[key]
        }
        let ticket
        for(;;){
            if(failure){
                if(port)try{await host({...resume,_cdpTurn:{port,ticket,abort:true}})}catch{}
                await dispose()
                throw failure
            }
            const turn={port,ticket}
            if(messages.length)turn.messages=messages.splice(0,32)
            const row=await host({...(ticket?resume:request),_cdpTurn:turn})
            if(!row._cdpTurn){
                if(row._cdpPort)port=row._cdpPort
                return row
            }
            port=row._cdpTurn.port
            ticket=row._cdpTurn.ticket
            for(const command of row._cdpTurn.commands){
                if(failure)break
                try{await stream.send(command)}catch(error){failed(error.message??error)}
            }
        }
    }
    return {
        async open(){await stream.open?.()},
        submit(request){
            const result=tail.then(()=>exchange(request))
            tail=result.then(()=>{},()=>{})
            return result
        },
        dispose
    }
}

function __chCheckSignal(signal){
    if(!signal?.aborted)return
    const error=new Error("The operation was aborted")
    error.name="AbortError"
    error.cause=signal.reason
    throw error
}

// Timers are local to this interpreter. Rust owns the actual sleep,
// and discards any unused deadlines when the script ends. A token
// cannot address another run or an arbitrary native operation.
function __chAbortTypes(){
    const timers=new Map()
    let next=1
    function setTimeout(fn,ms=0,...args){
        if(typeof fn!=="function")throw new TypeError("Expected timer callback")
        ms=Math.max(0,Math.ceil(Number(ms)))
        if(!Number.isFinite(ms) || ms>300000)throw new RangeError("Expected at most 300000 ms")
        if(timers.size>=64)throw new RangeError("Too many pending timers")
        const timer=__chDeadline()
        const id=next++
        timers.set(id,timer)
        timer.wait(ms).then(()=>{
            if(timers.delete(id))fn(...args)
        })
        return id
    }
    function clearTimeout(id){
        const timer=timers.get(id)
        if(timers.delete(id))timer.cancel()
    }
    const create={}
    class AbortSignal{
        constructor(key,controller){
            if(key!==create)throw new TypeError("Use AbortController")
            const listeners=new Set()
            let reason
            Object.defineProperties(this,{
                aborted:{get:()=>reason!==undefined},
                reason:{get:()=>reason}
            })
            this.addEventListener=(name,fn)=>{if(name==="abort" && fn && !this.aborted)listeners.add(fn)}
            this.removeEventListener=(name,fn)=>{if(name==="abort")listeners.delete(fn)}
            controller.abort=value=>{
                if(this.aborted)return
                if(value===undefined){value=new Error("The operation was aborted");value.name="AbortError"}
                reason=value
                const event={type:"abort",target:this,currentTarget:this}
                this.onabort?.(event)
                for(const fn of listeners){
                    if(typeof fn==="function")fn.call(this,event)
                    else fn.handleEvent(event)
                }
                listeners.clear()
            }
        }
        throwIfAborted(){if(this.aborted)throw this.reason}
        static abort(reason){
            const c=new AbortController()
            c.abort(reason)
            return c.signal
        }
        static timeout(ms){
            if(!Number.isInteger(ms) || ms<0)throw new RangeError("Expected a non-negative integer timeout")
            const c=new AbortController()
            setTimeout(()=>{
                const error=new Error("The operation timed out")
                error.name="TimeoutError"
                c.abort(error)
            },ms)
            return c.signal
        }
        static any(input){
            const signals=Array.from(input)
            const c=new AbortController()
            for(const signal of signals){
                if(!(signal instanceof AbortSignal))throw new TypeError("Expected AbortSignal")
                if(signal.aborted)return AbortSignal.abort(signal.reason)
            }
            function forward(event){
                for(const signal of signals)signal.removeEventListener("abort",forward)
                c.abort(event.target.reason)
            }
            for(const signal of signals)signal.addEventListener("abort",forward)
            return c.signal
        }
    }
    class AbortController{constructor(){this.signal=new AbortSignal(create,this)}}
    return {AbortSignal,AbortController,setTimeout,clearTimeout}
}
