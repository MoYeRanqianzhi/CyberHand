// WebKit's native bindings only exist in the page world. Keep both the
// event listener and every buffered value in an isolated world. The
// inspector consumes a promise, with no page events or console messages.
key=>{
    if(Object.hasOwn(globalThis,key))return
    let queue=[],size=0,wake
    let batch=0,received=0,waiters=[],closed=false
    const report=payload=>{
        if(closed)return
        if(queue.length>=2048 || size+payload.length>131072){
            // A null entry tells the host that this recording has a gap.
            if(queue[queue.length-1]!==null)queue.push(null)
        }else{
            queue.push(payload)
            size+=payload.length
        }
        wake?.()
    }
    report.read=()=>new Promise(resolve=>{
        // Rust asks for the next batch only after forwarding every item
        // from the previous one. This makes a read or stop a barrier for
        // earlier input even if it follows immediately in the same script.
        received=batch
        waiters=waiters.filter(({through,done})=>{
            if(through>received)return true
            done()
            return false
        })
        const ready=()=>{
            wake=null
            batch++
            resolve(queue)
            queue=[]
            size=0
        }
        if(queue.length)ready()
        else wake=ready
    })
    report.flush=()=>{
        const through=batch+Number(queue.length>0)
        if(!closed && through>received)return new Promise(done=>waiters.push({through,done}))
    }
    report.close=()=>{
        closed=true
        wake?.()
        for(const {done} of waiters)done()
        waiters=[]
    }
    Object.defineProperty(globalThis,key,{value:report,configurable:true})
}
