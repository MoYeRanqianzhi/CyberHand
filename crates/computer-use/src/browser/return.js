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
        if(ArrayBuffer.isView(v)){
            const types={Int8Array:"i8",Uint8Array:"ui8",Uint8ClampedArray:"ui8c",Int16Array:"i16",Uint16Array:"ui16",Int32Array:"i32",Uint32Array:"ui32",Float16Array:"f16",Float32Array:"f32",Float64Array:"f64",BigInt64Array:"bi64",BigUint64Array:"bui64"}
            const type=v.constructor.name
            return ["bytes",Array.from(new Uint8Array(v.buffer,v.byteOffset,v.byteLength)),Object.hasOwn(types,type)?types[type]:"ui8"]
        }
        if(v instanceof ArrayBuffer)return ["buffer",Array.from(new Uint8Array(v))]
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
