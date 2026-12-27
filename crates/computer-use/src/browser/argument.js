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
            case "bytes":return Uint8Array.from(v[1])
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
