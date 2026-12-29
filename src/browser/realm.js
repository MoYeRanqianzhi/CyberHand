// Dedicated workers share their page's cursor. Service workers share
// their context's cursor and keep their original identity as pages
// come and go. Neither listener set needs a second host subscription.
function __chWorker(item,parent,command,attachHandles){
    const api={
        url:()=>item.url,id:()=>item.id,isClosed:()=>item.closed || parent.isClosed(),
        async waitForClose(opts={}){
            if(!api.isClosed())await api.waitForEvent("close",opts)
        }
    }
    attachHandles(api,command,()=>{throw new Error("Workers do not have a DOM")})
    __chChildEvents(api,parent,{close:"workerclosed"},(name,event)=>{
        if(name==="close")return event.id()===api.id()
        return event.worker?.()===api
    },undefined,row=>{
        if(row.event==="workerclosed" && row.data.id===item.id)throw new Error("Worker was closed")
    })
    // Context teardown can revoke a journal cursor before the close
    // row is read. The parent's confirmed closure is also terminal.
    const wait=api.waitForEvent
    api.waitForEvent=async(name,opts={})=>{
        if(name!=="close")return wait(name,opts)
        const predicate=typeof opts==="function"?opts:opts.predicate
        if(!api.isClosed()){
            try{return await wait(name,opts)}
            catch(error){if(!parent.isClosed())throw error}
        }
        item.closed=true
        if(!predicate || await predicate(api))return api
        throw new Error("Worker was closed")
    }
    api.waitForConsoleMessage=(opts={})=>api.waitForEvent("console",opts)
    api.waitForWebSocket=(opts={})=>api.waitForEvent("websocket",opts)
    item.view=api
    return api
}

function __chWorkerSocket(data,parent,closed,worker){
    const api={
        url:()=>data.url,
        isClosed:()=>closed(),
        worker:()=>worker()
    }
    const convert=(name,frame)=>{
        if(name==="close")return api
        if(name==="socketerror")return frame.error
        return {payload:frame.opcode===2?__chBytes({base64:frame.data}):frame.data}
    }
    __chChildEvents(api,parent,{close:"socketclosed"},(_,event)=>event.id===data.id,convert,row=>{
        if(row.event==="workerclosed" && row.data.id===worker()?.id())throw new Error("Worker was closed")
        if(row.data?.id!==data.id)return
        if(row.event==="socketclosed")throw new Error("Socket closed")
        if(row.event==="socketerror")throw new Error("Socket error")
    })
    api.waitForFrameSent=opts=>api.waitForEvent("framesent",opts)
    api.waitForFrameReceived=opts=>api.waitForEvent("framereceived",opts)
    return api
}

function __chConsole(data,page,worker,attach){
    const args=data.handles?.length?attach.console(worker??page,data.handles)
        :(data.args||[]).map(value=>({jsonValue:async()=>value,toString:()=>String(value)}))
    return {worker:()=>worker,type:()=>data.type,text:()=>data.text,page:()=>page,timestamp:()=>data.timestamp,
        args:()=>args.slice(),
        location:()=>({url:data.url||"",lineNumber:data.lineNumber??0,columnNumber:data.columnNumber??0})}
}

// The host uses the worker ID for the event source when no page owns
// it. Do not bind that ID as a tab, including for socket or HTTP events.
function __chServiceWorkers(ctx,wide,attachHandles){
    const items=new Map(),sockets=new Map()
    function remember(data){
        let item=items.get(data.id)
        if(item)return item
        item={...data,closed:false}
        const command=async(action,params)=>{
            if(item.closed || ctx.isClosed())throw new Error("Service worker closed")
            const events=ctx._events
            const recipients=ctx.pages().filter(p=>p.listenerCount("console"))
            if(events.active())await events.before()
            for(const page of recipients)await page._events.before()
            try{return await wide(action,{...params,worker:item.id})}
            finally{
                for(const page of recipients)if(!page.isClosed())await page._events.after()
                if(!ctx.isClosed() && events.active())await events.after()
            }
        }
        __chWorker(item,ctx,command,attachHandles)
        item.source={
            _serviceWorker:item.view,
            mainFrame:()=>{throw new Error("Service worker requests do not have a frame")}
        }
        item.traffic=__chTraffic(item.source,command)
        items.set(data.id,item)
        return item
    }
    return {
        list:()=>Array.from(items.values()).filter(w=>!w.closed).map(w=>w.view),
        get:id=>items.get(id)?.view??null,
        source:worker=>remember(worker).source,
        update(data){
            for(const item of items.values())item.closed=true
            for(const row of data.workers)if(row.kind==="service_worker")
                Object.assign(remember(row),row,{closed:false})
            if(items.size>256)for(const [id,item] of items)if(item.closed && items.size>256)items.delete(id)
            if(sockets.size && data.sockets)for(const [id,s] of sockets)if(!data.sockets.includes(id))s.closed=true
        },
        async close(){
            for(const item of items.values())if(!item.closed){
                item.closed=true
                await ctx._events.emit("workerclosed",item.view)
            }
        },
        decode(row){
            const d=row.data
            if(row.event==="serviceworker" || row.event==="workerclosed"){
                const item=remember(d)
                if(row.event==="workerclosed")item.closed=true
                return item.view
            }
            // A short-lived worker may have already disappeared from
            // the live list when an event-only subscriber reads the row.
            let item=items.get(row.tab)
            if(!item && d?.workerUrl!==undefined){
                item=remember({id:row.tab,url:d.workerUrl,kind:"service_worker"})
                item.closed=true
            }
            if(!item)return d
            switch(row.event){
                case "console":return __chConsole(d,null,item.view,attachHandles)
                case "request":case "requestfinished":case "requestfailed":return item.traffic(d)?.request
                case "response":return item.traffic(d)?.response
                case "websocket":{
                    if(sockets.has(d.id))return sockets.get(d.id).view
                    const s={closed:false}
                    s.view=__chWorkerSocket(d,ctx,()=>s.closed||item.closed,()=>item.view)
                    if(sockets.size>=512)sockets.delete(sockets.keys().next().value)
                    sockets.set(d.id,s)
                    return s.view
                }
                case "socketclosed":if(sockets.has(d.id))sockets.get(d.id).closed=true
            }
            return d
        }
    }
}

// Synchronous frame and worker lookups use the latest receipt for the
// tab. Keep each object's identity across updates, including renderer swaps.
function __chRealms(state,makePage,attachHandles,services) {
    let frames=[],workers=[]
    const frameIndex=new Map(),workerIndex=new Map(),sockets=new Map()
    let activeSockets=new Set()
    const main={name:"",url:state.url}
    function view(item){
        if(!item)return null
        if(!item.view)item.view=makePage(state,[],item)
        return item.view
    }
    // The host has already sent a current tree with the event batch.
    // Decoding an older event must not rewind a live frame or reattach
    // a detached one. Preserve recently detached objects for listeners.
    function frame(data) {
        const id=data.id??data.frameId
        return view(frameIndex.get(id)??{...data,id,detached:true})
    }
    function worker(data) {
        let item=workerIndex.get(data.id)
        if(item)return item.view
        item={...data,closed:false}
        workerIndex.set(data.id,item)
        return __chWorker(item,state.page,(action,p)=>state.page._run(action,{...p,worker:item.id}),attachHandles)
    }
    function update(data){
        if(!data)return
        if("viewport" in data)state.viewport=data.viewport
        activeSockets=new Set(data.sockets||[])
        if(sockets.size>512)for(const id of sockets.keys())if(!activeSockets.has(id) && sockets.size>512)sockets.delete(id)
        for(const item of frames)item.detached=true
        if(main.loaderId && data.frames[0]?.loaderId && main.loaderId!==data.frames[0].loaderId)
            state.releaseCallbacks()
        frames=data.frames.map((f,i)=>{
            const item=i===0?main:(frameIndex.get(f.id)??{})
            Object.assign(item,f,{detached:false})
            frameIndex.set(f.id,item)
            return item
        })
        for(const item of workers)item.closed=true
        services().update(data)
        workers=data.workers.filter(w=>w.kind!=="service_worker").map(w=>{
            worker(w)
            const item=workerIndex.get(w.id)
            Object.assign(item,w,{closed:false})
            return item
        })
        if(frameIndex.size>256)for(const [id,item] of frameIndex)if(item.detached && frameIndex.size>256)frameIndex.delete(id)
        if(workerIndex.size>256)for(const [id,item] of workerIndex)if(item.closed && workerIndex.size>256)workerIndex.delete(id)
    }
    return {
        socket(data) {
            if(sockets.has(data.id))return sockets.get(data.id)
            const api=__chWorkerSocket(data,state.page,()=>state.closed||!activeSockets.has(data.id),
                ()=>workerIndex.get(data.workerId)?.view??null)
            sockets.set(data.id,api)
            return api
        },
        update,frame,worker,byWorker:id=>workerIndex.get(id)?.view??services().get(id),
        main:()=>view(main),
        get:id=>frameIndex.get(id)?.detached?null:view(frameIndex.get(id)),
        children:id=>frames.filter(f=>f.parentId===id).map(view),
        frames:()=>frames.length?frames.filter(f=>!f.detached).map(view):[view(main)],
        workers:(kind="worker")=>workers.filter(w=>!w.closed && w.kind===kind).map(w=>w.view),
        find(filter){
            const params=typeof filter==="string"?{name:filter}:filter
            const name=params.name, url=params.url
            const matchURL=__chMatchURL(url,state.page._baseURL(),true)
            const matchName=value=>name===undefined || (name instanceof RegExp?name.test(value):name===value)
            return view(frames.find(f=>!f.detached && matchName(f.name) && matchURL({url:()=>f.url})))
        }
    }
}
