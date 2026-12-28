// The client embeds parseInitScriptArg in the source it sends for
// addInitScript({exposeFunctions:true}). Only named functions registered
// in this document are callable. Nothing is installed at window[name].
(name,exposed,decode)=>{
    const key="__playwright__binding__controller__"
    function install(){
        const bindings=new Map()
        const controller={
            bind(name,fn){
                bindings.set(name,fn)
                return ()=>{
                    if(bindings.get(name)===fn)bindings.delete(name)
                    if(!bindings.size&&globalThis[key]===controller)delete globalThis[key]
                }
            },
            callBinding(name,...args){
                const fn=bindings.get(name)
                if(!fn)throw new Error("Callback is no longer registered")
                return fn(...args)
            },
            parseInitScriptArg(value){
                // The source string embeds the compact in-page format,
                // distinct from channel messages. Each container gets
                // an implicit ID before its children are visited.
                const objects=[]
                function read(v){
                    if(v===null||typeof v!=="object")return v
                    if(Array.isArray(v)){
                        const kind=v[0]
                        const obj=kind==="a"?[]:kind==="s"?new Set():kind==="m"?new Map():{}
                        objects.push(obj)
                        for(let i=1;i<v.length;){
                            if(kind==="a")obj.push(read(v[i++]))
                            else if(kind==="s")obj.add(read(v[i++]))
                            else if(kind==="m")obj.set(read(v[i++]),read(v[i++]))
                            else Object.defineProperty(obj,v[i++],{enumerable:true,configurable:true,writable:true,value:read(v[i++])})
                        }
                        return obj
                    }
                    if("fn" in v)return (...args)=>controller.callBinding(v.fn,...args)
                    if("ref" in v)return objects[v.ref-1]
                    if("v" in v){
                        if(v.v==="undefined")return undefined
                        if(v.v==="null")return null
                        return Number(v.v)
                    }
                    if("d" in v)return new Date(v.d)
                    if("u" in v)return new URL(v.u)
                    if("bi" in v)return BigInt(v.bi)
                    if("r" in v)return new RegExp(v.r.p,v.r.f)
                    if("e" in v)return decode(["error",v.e.n,v.e.m,v.e.s],[])
                    if("ta" in v)return decode(["bytes",Uint8Array.from(atob(v.ta.b),ch=>ch.charCodeAt(0)),v.ta.k],[])
                    if("ab" in v)return Uint8Array.from(atob(v.ab.b),ch=>ch.charCodeAt(0)).buffer
                    throw new TypeError("Invalid initialization argument")
                }
                return read(value)
            }
        }
        Object.defineProperty(globalThis,key,{configurable:true,value:controller})
        return controller
    }
    return (globalThis[key]??install()).bind(name,exposed)
}
