// The page-only inspector has no native binding primitive. Keep one
// bounded mailbox in each document. A new reader waits on a Promise
// until the next delivery. No timer, console channel or host URL.
key=>{
    if(Object.hasOwn(globalThis,key))return
    let pending,queue=[],size=0,closed=false
    function drain(){
        if(!pending||!queue.length)return
        const resolve=pending,batch=queue
        pending=undefined
        queue=[]
        size=0
        resolve(batch)
    }
    function send(value){
        if(closed)throw Error("Binding closed")
        if(typeof value!=="string"||value.length>1048576||queue.length>=64||size+value.length>4194304)
            throw Error("Binding queue is full")
        queue.push(value)
        size+=value.length
        drain()
    }
    function read(){
        return new Promise(resolve=>{
            if(pending||closed)throw Error("Binding reader unavailable")
            pending=resolve
            drain()
        })
    }
    function close(){
        closed=true
        queue=[]
        pending?.([])
        pending=undefined
        if(globalThis[key]===send)delete globalThis[key]
    }
    Object.defineProperties(send,{read:{value:read},close:{value:close}})
    Object.defineProperty(globalThis,key,{value:send,configurable:true})
}
