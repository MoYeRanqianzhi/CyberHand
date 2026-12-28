// Decode the value graph in the destination execution context. Object
// keys such as __proto__ stay ordinary data properties.
(input,refs)=>{
    const seen=[]
    function read(v){
        switch(v[0]){
            case "undefined":return undefined
            case "ref":return refs[v[1]]
            case "link":return seen[v[1]]
            case "date":return new Date(v[1])
            case "url":return new URL(v[1])
            case "big":return BigInt(v[1])
            case "number":return Number(v[1])
            case "regexp":return new RegExp(v[1],v[2])
            case "error":return Object.assign(new Error(v[2]),{name:v[1],stack:v[3]})
            case "callback":return (...args)=>globalThis[v[1]](...args)
            case "channelBinding":return (...args)=>globalThis.__playwright__binding__controller__.callBinding(v[1],...args)
            case "buffer":return Uint8Array.from(v[1]).buffer
            case "bytes":{
                const bytes=Uint8Array.from(v[1])
                // The type is data, never a property path or source.
                const types={i8:Int8Array,ui8:Uint8Array,ui8c:Uint8ClampedArray,i16:Int16Array,ui16:Uint16Array,i32:Int32Array,ui32:Uint32Array,f16:globalThis.Float16Array,f32:Float32Array,f64:Float64Array,bi64:BigInt64Array,bui64:BigUint64Array}
                const Type=Object.hasOwn(types,v[2])?types[v[2]]:Uint8Array
                return new Type(bytes.buffer)
            }
            case "list":case "object":{
                const result=v[0]==="list"?[]:{}
                seen.push(result)
                for(const [key,value] of v[1])Object.defineProperty(result,key,{value:read(value),writable:true,configurable:true,enumerable:true})
                return result
            }
            default:return v[1]
        }
    }
    return read(input)
}
