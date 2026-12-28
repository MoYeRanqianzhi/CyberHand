// Each route has two endpoints. A handler takes over just its own
// direction. Without a handler the document can forward to the native
// socket immediately, without serializing traffic through the script.
function __chSocketRule(match,fn,base){
    if(typeof fn!=="function")throw new TypeError("Expected a WebSocket route handler")
    const connections=new Map()
    if(typeof match==="string" && !match.startsWith("*") && (base || /^wss?:\/\//i.test(match))){
        match=new URL(match,base).href.replace(/^http/i,"ws")
    }
    const matches=typeof match==="function"?url=>match(new URL(url)):
        url=>__chMatchURL(match)({url:()=>url})
    function encode(message){
        if(typeof message==="string")return message
        if(!(message instanceof Uint8Array))throw new TypeError("Expected a string or Uint8Array")
        let binary=""
        for(const byte of message)binary+=String.fromCharCode(byte)
        return {base64:btoa(binary)}
    }
    function connection(frame,open,owner,channelPost){
        let connected=false,actions,started=false
        const handlers=new Map()
        function post(action){
            if(actions){actions.push(action);return}
            if(channelPost)return channelPost(action)
            // An endpoint may also be retained by the script and used
            // between callbacks. Its random document ID must still exist.
            if(frame.isDetached())return
            return frame.evaluate(({owner,id,action})=>{
                globalThis[Symbol.for("CyberHand.WebSocket")]?.apply(owner,id,action)
            },{owner,id:open.id,action}).catch(e=>{if(!frame.isDetached())throw e})
        }
        function listen(key,callback){
            if(typeof callback!=="function")throw new TypeError("Expected a WebSocket listener")
            handlers.set(key,callback)
            if(started && !actions)return post({listen:key})
        }
        const endpoint=side=>({
            url:()=>open.url,protocols:()=>open.protocols.slice(),
            send:message=>post({side,message:encode(message)}),
            close:async({code,reason}={})=>post({side,close:true,code,reason}),
            onMessage:callback=>listen(side,callback),
            onClose:callback=>listen(side+"Close",callback)
        })
        const page=endpoint("page"),server=endpoint("server")
        page.connectToServer=()=>{
            if(connected||started)throw new Error("Call connectToServer once during route setup")
            connected=true
            return server
        }
        return async event=>{
            actions=[]
            try{
                if(event.kind==="open"){
                    await fn(page)
                    started=true
                }else if(event.kind==="message"){
                    const payload=typeof event.message==="string"?event.message:__chBytes(event.message)
                    await handlers.get(event.side)?.(payload)
                }else if(event.kind==="close"){
                    await handlers.get(event.side+"Close")?.(event.code,event.reason)
                }
                const flags={}
                for(const name of handlers.keys())flags[name]=true
                return {actions,handlers:flags,connect:connected}
            }finally{actions=undefined}
        }
    }
    const route=async ({frame,registration,channelPost},event)=>{
        if(typeof event?.id!=="string" || event.id.length>80)throw new Error("Invalid socket identity")
        // A context channel may not identify any frame. Its connection
        // already gives each socket a unique local ID across navigations.
        const key=channelPost?event.id:frame.id()+"/"+frame._frameId()+"/"+event.id
        if(event.kind==="ended"){connections.delete(key);return}
        if(event.kind==="open"){
            if(!await matches(event.url))return null
            if(connections.size>=512||connections.has(key))throw new Error("Too many WebSocket routes")
            connections.set(key,{frame,loader:frame?._loader(),dispatch:connection(frame,event,registration,channelPost)})
        }
        const active=connections.get(key)
        if(!active || active.frame!==frame)throw new Error("WebSocket route no longer active")
        try{return await active.dispatch(event)}
        finally{if(event.last)connections.delete(key)}
    }
    // A discarded document cannot run its WebSocket close listeners.
    // The host still knows which frame owned each route before the swap.
    route.retire=async()=>{
        for(const [key,item] of connections){
            if(item.frame && (item.frame.isDetached()||item.frame._loader()!==item.loader)){
                connections.delete(key)
                await item.dispatch({kind:"close",side:"page"})
            }
        }
    }
    return route
}
