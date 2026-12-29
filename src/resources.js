// The interpreter exposes a fixed set of well-known symbols. Install
// private property keys for explicit resource management in this VM.
// A resource registers a function, never a native object or process ID.
function __chResourceKeys(){
    for(const key of ["dispose","asyncDispose"])if(Symbol[key]===undefined)
        Object.defineProperty(Symbol,key,{value:"@@Symbol."+key})
}
function __chDisposable(value,method="dispose"){
    Object.defineProperty(value,Symbol.asyncDispose,{value:()=>value[method]()})
    return value
}

// The source linker surrounds each scope with one try/finally. Keep the
// receiver and function selected at acquisition time. If a release fails,
// continue unwinding and preserve the previous error, even a thrown null.
function __chResources(){
    const items=[]
    let failed=false,error
    function fail(reason){
        if(failed){
            const both=new Error("An error was suppressed during disposal")
            both.name="SuppressedError"
            both.error=reason
            both.suppressed=error
            error=both
        }else{
            error=reason
            failed=true
        }
    }
    function take(value,async){
        if(value==null)return value
        const release=(async?value[Symbol.asyncDispose]:undefined)??value[Symbol.dispose]
        if(typeof release!=="function")throw new TypeError("Expected a disposable resource")
        items.push({release,value,async})
        return value
    }
    function close(){
        while(items.length){
            const {release,value}=items.pop()
            try{release.call(value)}catch(reason){fail(reason)}
        }
        if(failed)throw error
    }
    async function closeAsync(){
        while(items.length){
            const item=items.pop()
            try{
                const result=item.release.call(item.value)
                if(item.async)await result
            }catch(reason){fail(reason)}
        }
        if(failed)throw error
    }
    return {take,fail,close,closeAsync}
}
