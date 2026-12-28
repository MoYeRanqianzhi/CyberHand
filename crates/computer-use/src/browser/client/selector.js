// A peer may snapshot the context's selector list the first time it
// enters a world. Keep a fixed registration there and own the much
// shorter-lived factories per document and script. A normal query
// contains only an opaque ID and data. Only the distinct install call
// from Rust can introduce an explicitly registered factory.
key=>{
    const engines=new Map()
    const parse=JSON.parse
    const compile=globalThis.eval
    return {
        queryAll(root,body){
            const [operation,id,value]=parse(body)
            if(operation==="query"){
                const engine=engines.get(id)
                if(!engine)throw Error("Selector engine is not installed in this document")
                return engine.queryAll(root,value)
            }
            if(operation!==key || root!==document)throw Error("Invalid selector registration")
            if(value===null){
                for(const name of engines.keys())if(name.startsWith(id+"/"))engines.delete(name)
                return []
            }
            for(const [name,code] of value){
                const alias=id+"/"+name
                if(engines.has(alias))continue
                if(engines.size>=512)throw Error("Too many selector engines in this document")
                const factory=compile("(\n"+code+"\n)")
                const engine=typeof factory==="function"?factory():factory
                if(typeof engine?.queryAll!=="function")throw Error("Expected a selector engine")
                engines.set(alias,engine)
            }
            // queryCount can return zero when its document disappears.
            // Require a positive acknowledgement before caching an install.
            return [document.documentElement]
        }
    }
}
