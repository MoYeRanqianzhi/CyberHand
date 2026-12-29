// The page must format values before the protocol turns Map into {}
// or rejects BigInt. Preserve ordinary data as typed JSON for callers.
// Inspection is bounded and never follows an accessor a second time.
function inspectResult(value) {
    const active=new Set()
    let left=4096
    function inspect(item,depth) {
        if(typeof item==="bigint")return String(item)+"n"
        if(typeof item==="string")return JSON.stringify(item)
        if(item===null || typeof item!=="object")return String(item)
        if(active.has(item))return "[Circular]"
        if(depth>=12 || left<=0)return "…"
        active.add(item)
        const render=x=>inspect(x,depth+1)
        try {
            if(item instanceof RegExp || item instanceof Error || item instanceof Date)return String(item)
            const entries=[]
            if(item instanceof Map || item instanceof Set) {
                for(const row of item) {
                    if(--left<0){entries.push("…");break}
                    entries.push(item instanceof Map?render(row[0])+" => "+render(row[1]):render(row))
                }
                return (item instanceof Map?"Map":"Set")+"("+item.size+") { "+entries.join(", ")+" }"
            }
            const list=Array.isArray(item)
            for(const key in item) {
                if(!Object.hasOwn(item,key))continue
                if(--left<0){entries.push("…");break}
                const prop=Object.getOwnPropertyDescriptor(item,key)
                const label=list?"":JSON.stringify(key)+": "
                entries.push(label+(prop&&"value" in prop?render(prop.value):"[Getter]"))
            }
            return (list?"[ ":"{ ")+entries.join(", ")+(list?" ]":" }")
        }finally{active.delete(item)}
    }
    try {
        const data=JSON.stringify(value,(_,v)=>{
            if(v instanceof Map || v instanceof Set || v instanceof RegExp || v instanceof Error ||
               typeof v==="function" || typeof v==="symbol" || typeof v==="undefined" ||
               typeof v==="number"&&!Number.isFinite(v))throw Error()
            return v
        })
        return JSON.parse(data)
    }catch{
        return inspect(value,0)
    }
}
