// This wrapper executes in a document. It only knows its own callback
// name. The browser supplies the actual execution context to the host.
(name,key,encode,decode,mount,wide,channel,hidden)=>{
    const send=globalThis[key]
    if(typeof send!=="function" || send.receive)return
    const pending=new Map(), previous=Object.getOwnPropertyDescriptor(globalThis,name)
    let next=0,closed=false
    function exposed(...args){
        return new Promise((resolve,reject)=>{
            if(closed)throw new Error("The exposed function is no longer active")
            if(pending.size>=64)throw new Error("Too many pending calls")
            const id=++next
            // Each Playwright argument has its own graph of reference
            // IDs. Local scripts receive the arguments in one graph.
            // Socket messages already have a small typed envelope.
            // The host validates that envelope independently of JS.
            const payload=JSON.stringify([id,channel==="socket"?args[0]:channel?args.map(encode):encode(args)])
            if(payload.length>262144)throw new Error("Binding arguments too large")
            pending.set(id,{resolve,reject})
            try{send(payload)}catch(error){pending.delete(id);reject(error)}
        })
    }
    Object.defineProperty(send,"receive",{value:(id,data,error)=>{
        const call=pending.get(id)
        if(!call)return
        pending.delete(id)
        if(error!==null)call.reject(new Error(error))
        else try{call.resolve(channel==="socket"?data:decode(data,[]))}catch(e){call.reject(e)}
    }})
    const unmount=hidden?hidden(name,exposed,decode):mount?.(exposed,wide,name)
    Object.defineProperty(send,"dispose",{value:()=>{
        closed=true
        unmount?.()
        for(const call of pending.values())call.reject(new Error("The exposed function was removed"))
        pending.clear()
        if(Object.getOwnPropertyDescriptor(globalThis,name)?.value===exposed){
            if(previous)Object.defineProperty(globalThis,name,previous)
            else delete globalThis[name]
        }
        if(globalThis[key]===send)delete globalThis[key]
    }})
    if(!mount&&!hidden)Object.defineProperty(globalThis,name,{configurable:true,writable:true,value:exposed})
}
