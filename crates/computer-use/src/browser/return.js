// Preserve the values JSON cannot express without exposing a native
// object ID. An element is useful as a handle, never as executable data.
value=>{
    const seen=new Map()
    function encode(v){
        if(v===undefined || typeof v==="symbol" || typeof v==="function")return ["undefined"]
        if(typeof v==="number" && (!Number.isFinite(v) || Object.is(v,-0)))
            return ["number",Object.is(v,-0)?"-0":String(v)]
        if(typeof v==="bigint")return ["big",String(v)]
        if(v===null || typeof v!=="object")return ["value",v]
        if(v instanceof Date)return ["date",v.toISOString()]
        if(v instanceof URL)return ["url",v.href]
        if(v instanceof RegExp)return ["regexp",v.source,v.flags]
        if(v instanceof Error)return ["error",v.name,v.message,v.stack]
        if(ArrayBuffer.isView(v))return ["bytes",Array.from(new Uint8Array(v.buffer,v.byteOffset,v.byteLength))]
        if(v instanceof ArrayBuffer)return ["bytes",Array.from(new Uint8Array(v))]
        if(seen.has(v))return ["link",seen.get(v)]
        seen.set(v,seen.size)
        const entries=[]
        for(const key of Object.keys(v)){
            let item
            try{item=v[key]}catch{continue}
            entries.push([key,encode(item)])
        }
        return [Array.isArray(v)?"list":"object",entries]
    }
    return encode(value)
}
