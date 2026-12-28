// HTTP data crosses the interpreter boundary as values. Response handles
// address a body held by Rust and expire when the run ends.
function __chBase64(bytes) {
    return bytes.toBase64()
}

function __chCookieFilter(filter={}){
    const options={}
    for(const key of ["name","domain","path"]){
        const v=filter[key]
        if(v!==undefined)options[key]=v instanceof RegExp?{regex:v.source,flags:v.flags}:v
    }
    return options
}

function __chApiResponse(row,command) {
    let disposed=false
    const responseId=row.responseId
    const response={
        _apiResponse:responseId,
        url:()=>row.url,status:()=>row.status,statusText:()=>row.statusText,
        ok:()=>row.status>=200 && row.status<300,
        headersArray:()=>row.headers.map(item=>({...item})),
        async securityDetails(){return row.securityDetails && {...row.securityDetails}},
        async serverAddr(){return row.serverAddr && {...row.serverAddr}},
        timing:()=>({...row.timing}),
        headers(){
            const out=Object.create(null)
            for(const {name,value} of row.headers){
                const key=name.toLowerCase()
                out[key]=out[key]===undefined ? value : out[key]+(key==="set-cookie"?"\n":", ")+value
            }
            return out
        },
        async fetchLog(){
            if(disposed)throw new Error("API response disposed")
            return command("api-log",{responseId})
        },
        async _fetchLog(){return response.fetchLog()},
        async body(){
            if(disposed)throw new Error("API response disposed")
            const result=__chBrowserBuffer(row.size)
            for(let offset=0;offset<result.length;){
                const part=__chBytes(await command("api-read",{responseId,offset}))
                if(!part.length)throw new Error("Incomplete API response")
                result.set(part,offset)
                offset+=part.length
            }
            return result
        },
        async text(){return new TextDecoder().decode(await response.body())},
        async json(){return JSON.parse(await response.text())},
        async dispose(){
            if(!disposed)await command("api-response-dispose",{responseId})
            disposed=true
        }
    }
    return response
}

// A disposable belongs to the operation that created it. Stopping a
// chunk explicitly or replacing it invalidates its old disposable.
function __chTracing(command,startHar,stopHar) {
    let trace,chunk
    const groups=[]
    const finish=async(full,opts)=>{
        const action=full?"tracing-stop":"tracing-stop-chunk"
        const result=await command(action,{...opts,discard:opts?.path===undefined})
        if(full)trace=undefined
        chunk=undefined
        groups.length=0
        return result
    }
    async function start(full,opts){
        const files=await command(full?"tracing-start":"tracing-start-chunk",opts)
        groups.length=0
        let pending
        const handle={files,dispose:()=>{
            if((full?trace:chunk)===handle)pending??=finish(full)
            return pending
        }}
        if(full)trace=handle
        chunk=handle
        return handle
    }
    async function groupEnd(){
        await command("tracing-group-end",{})
        groups.pop()
    }
    return {
        startHar,stopHar,
        start:opts=>start(true,opts),
        stop:opts=>finish(true,opts),
        startChunk:opts=>start(false,opts),
        stopChunk:opts=>finish(false,opts),
        async group(name,opts){
            await command("tracing-group",{...opts,name})
            let pending
            const handle={dispose:()=>{
                if(groups.at(-1)===handle)pending??=groupEnd()
                return pending
            }}
            groups.push(handle)
            return handle
        },
        groupEnd
    }
}

function __chRequestContext(raw,shared) {
    let disposed=false
    const call=async(action,data)=>{
        if(disposed)throw new Error("API context disposed")
        return raw(action,data)
    }
    async function fetch(input,options={}) {
        const opts={...options}
        let url=input
        if(input && typeof input.url==="function"){
            url=opts.url??input.url()
            const headers={...input.headers()}
            // Network framing and credentials are recalculated by the
            // transport. A URL override must never send site credentials
            // or private custom headers to an unrelated origin.
            const cross=new URL(url).origin!==new URL(input.url()).origin
            for(const k of Object.keys(headers)){
                if(cross || ["host","connection","cookie","content-length","transfer-encoding","upgrade","proxy-authorization"].includes(k.toLowerCase()))delete headers[k]
            }
            opts.headers={...headers,...opts.headers}
            opts.method=opts.method??input.method()
            if(opts.data===undefined && opts.form===undefined && opts.multipart===undefined){
                const data=opts.postData??input.postDataBuffer?.()??input.postData()
                if(data!==null && data!==undefined)opts.data=data
            }
            delete opts.postData
            delete opts.url
        }
        if(opts.data instanceof Uint8Array){opts.dataBase64=__chBase64(opts.data);delete opts.data}
        if(opts.params instanceof URLSearchParams)opts.params=opts.params.toString()
        if(opts.form instanceof URLSearchParams)opts.form=opts.form.toString()
        if(opts.multipart){
            const encode=value=>{
                if(!value || typeof value!=="object")return value
                if(Array.isArray(value))return value.map(encode)
                if(!(value.buffer instanceof Uint8Array))throw new TypeError("Expected multipart file bytes")
                return {name:value.name,mimeType:value.mimeType,base64:__chBase64(value.buffer)}
            }
            opts.multipart=Object.fromEntries(Object.entries(opts.multipart).map(([k,v])=>[k,encode(v)]))
        }
        return __chApiResponse(await call("api-fetch",{url:String(url),options:opts}),call)
    }
    const record=(action,opts)=>call(action,{...opts,apiTracing:true})
    let active
    async function startHar(path,opts={}){
        if(typeof path!=="string" || !path.length)throw new TypeError("Expected a HAR file path")
        const {urlFilter,content,resourcesDir}=opts
        const filter=urlFilter instanceof RegExp?{regex:urlFilter.source,flags:urlFilter.flags}:urlFilter
        const {identifier}=await record("har-start",{...opts,path,urlFilter:filter})
        let pending
        const finish=async()=>{
            try{await record("har-stop",{path,identifier,content,resourcesDir})}
            finally{if(active===handle)active=undefined}
        }
        const handle={dispose:()=>pending??=finish()}
        active=handle
        return handle
    }
    async function stopHar(){if(active)await active.dispose()}
    const api={
        tracing:__chTracing(record,startHar,stopHar),
        fetch,
        cookies:urls=>shared?shared.cookies(urls):call("api-cookies",{options:urls===undefined?{}:{urls:Array.isArray(urls)?urls:[urls]}}),
        addCookies:cookies=>shared?shared.addCookies(cookies):call("api-add-cookies",{options:{cookies}}),
        clearCookies:opts=>shared?shared.clearCookies(opts):call("api-clear-cookies",{options:__chCookieFilter(opts)}),
        storageState:opts=>shared?shared.storageState(opts):call("api-storage-state",{options:opts??{},path:opts?.path}),
        async dispose(){
            if(!disposed)await stopHar()
            if(!disposed && !shared)await call("api-dispose",{})
            disposed=true
        }
    }
    for(const name of ["get","head","delete","patch","post","put"])
        api[name]=(url,options)=>fetch(url,{...options,method:name.toUpperCase()})
    return api
}

// Keep binary material as bytes until it crosses the JSON boundary.
// File paths are resolved by Rust under the caller's own file policy.
function __chClientOptions(options){
    if(options.clientCertificates===undefined)return options
    if(!Array.isArray(options.clientCertificates))throw new TypeError("Expected clientCertificates array")
    return {...options,clientCertificates:options.clientCertificates.map(entry=>{
        const row={...entry}
        for(const name of ["cert","key","ca","pfx"]){
            const bytes=row[name]
            if(bytes instanceof Uint8Array)row[name]=__chBase64(bytes)
            else if(typeof bytes==="string" && bytes.trimStart().startsWith("-----BEGIN"))
                row[name]=__chBase64(new TextEncoder().encode(bytes))
        }
        return row
    })}
}

function __chRequestFactory(host,open){
    return {async newContext(options={}){
        options=__chClientOptions(options)
        const requestContext=(await (open?open(options):host({action:"api-new",options}))).result
        const command=async(action,data)=>(await host({action,...data,requestContext})).result
        return __chRequestContext(command)
    }}
}
