// Synchronous frame and worker lookups use the latest receipt for the
// tab. Keep each object's identity across updates, including renderer swaps.
function __chRealms(state,makePage,attachHandles) {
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
        const api={
            url:()=>item.url,id:()=>item.id,isClosed:()=>item.closed,
            waitForClose:async(opts={})=>{
                if(item.closed)return
                await state.page.waitForEvent("workerclosed",{...opts,predicate:w=>w.id()===item.id})
                item.closed=true
            }
        }
        const command=(action,p)=>state.page._run(action,{...p,worker:item.id})
        attachHandles(api,command,()=>{throw new Error("Workers do not have a DOM")})
        __chChildEvents(api,state.page,{close:"workerclosed"},(name,event)=>{
            if(name==="close")return event.id()===api.id()
            return event.worker?.()===api
        })
        api.waitForConsoleMessage=(opts={})=>api.waitForEvent("console",opts)
        api.waitForWebSocket=(opts={})=>api.waitForEvent("websocket",opts)
        item.view=api
        return api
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
        workers=data.workers.map(w=>{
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
            const api={
                url:()=>data.url,
                isClosed:()=>state.closed||!activeSockets.has(data.id),
                worker:()=>workerIndex.get(data.workerId)?.view??null
            }
            const convert=(name,frame)=>{
                if(name==="close")return api
                if(name==="socketerror")return frame.error
                return {payload:frame.opcode===2?__chBytes({base64:frame.data}):frame.data}
            }
            __chChildEvents(api,state.page,{close:"socketclosed"},(_,event)=>event.id===data.id,convert)
            api.waitForFrameSent=opts=>api.waitForEvent("framesent",opts)
            api.waitForFrameReceived=opts=>api.waitForEvent("framereceived",opts)
            sockets.set(data.id,api)
            return api
        },
        update,frame,worker,byWorker:id=>workerIndex.get(id)?.view??null,
        main:()=>view(main),
        get:id=>frameIndex.get(id)?.detached?null:view(frameIndex.get(id)),
        children:id=>frames.filter(f=>f.parentId===id).map(view),
        frames:()=>frames.length?frames.filter(f=>!f.detached).map(view):[view(main)],
        workers:(kind="worker")=>workers.filter(w=>!w.closed && w.kind===kind).map(w=>w.view),
        find(filter){
            const params=typeof filter==="string"?{name:filter}:filter
            const name=params.name, url=params.url
            const matches=(test,val)=>test===undefined || (typeof test==="function"?test(new URL(val)):
                test instanceof RegExp?test.test(val):test===val)
            return view(frames.find(f=>!f.detached && matches(name,f.name) && matches(url,f.url)))
        }
    }
}
