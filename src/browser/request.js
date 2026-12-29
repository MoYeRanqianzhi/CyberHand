// HTTP data crosses the interpreter boundary as values. Response handles
// address a body held by Rust and expire when the run ends.
function __chBase64(bytes) {
    return bytes.toBase64()
}

// Form entries live only in this interpreter. A byte payload is copied
// when the Blob is constructed and can be read repeatedly without sharing
// a mutable buffer with an in-flight upload. File paths are a separate
// host operation and never become readable Blob objects here.
function __chFormTypes(){
    const content=new WeakMap()
    class Blob {
        constructor(parts=[],options={}){
            const chunks=Array.from(parts,part=>{
                if(part instanceof Blob)return content.get(part)
                if(ArrayBuffer.isView(part))return new Uint8Array(part.buffer,part.byteOffset,part.byteLength)
                if(part instanceof ArrayBuffer)return new Uint8Array(part)
                return new TextEncoder().encode(String(part))
            })
            // Blob.slice and bytes must copy. A Buffer slice shares
            // storage, so retain an ordinary Uint8Array view here.
            const bytes=new Uint8Array(__chBrowserBuffer(chunks.reduce((n,b)=>n+b.length,0)).buffer)
            let offset=0
            for(const chunk of chunks){bytes.set(chunk,offset);offset+=chunk.length}
            content.set(this,bytes)
            const type=String(options.type??"")
            Object.defineProperty(this,"type",{value:/[^\x20-\x7e]/.test(type)?"":type.toLowerCase()})
        }
        get size(){return content.get(this).length}
        async bytes(){return content.get(this).slice()}
        async arrayBuffer(){return content.get(this).slice().buffer}
        async text(){return new TextDecoder().decode(content.get(this))}
        slice(start,end,type){return new Blob([content.get(this).subarray(start,end)],{type})}
        get [Symbol.toStringTag](){return "Blob"}
    }
    class File extends Blob {
        constructor(parts,name,opts={}){
            super(parts,opts)
            Object.defineProperties(this,{
                name:{value:String(name)},
                lastModified:{value:Number(opts.lastModified??Date.now())}
            })
        }
        get [Symbol.toStringTag](){return "File"}
    }
    const forms=new WeakMap()
    function field(value,filename){
        if(value instanceof Blob){
            if(filename===undefined && value instanceof File)return value
            return new File([value],filename??"blob",{type:value.type,lastModified:value.lastModified})
        }
        if(filename!==undefined)throw new TypeError("A filename requires a Blob")
        return String(value)
    }
    class FormData {
        constructor(){forms.set(this,[])}
        append(name,value,filename){forms.get(this).push([String(name),field(value,filename)])}
        set(name,value,filename){
            const key=String(name),entry=[key,field(value,filename)]
            const rows=forms.get(this),index=rows.findIndex(row=>row[0]===key)
            if(index<0)rows.push(entry)
            else{
                this.delete(key)
                forms.get(this).splice(index,0,entry)
            }
        }
        delete(name){const key=String(name);forms.set(this,forms.get(this).filter(row=>row[0]!==key))}
        has(name){return this.get(name)!==null}
        get(name){const key=String(name);return forms.get(this).find(row=>row[0]===key)?.[1]??null}
        getAll(name){const key=String(name);return forms.get(this).filter(row=>row[0]===key).map(row=>row[1])}
        entries(){return forms.get(this).map(row=>row.slice()).values()}
        keys(){return forms.get(this).map(row=>row[0]).values()}
        values(){return forms.get(this).map(row=>row[1]).values()}
        forEach(fn,receiver){for(const [name,value] of this)fn.call(receiver,value,name,this)}
        [Symbol.iterator](){return this.entries()}
        get [Symbol.toStringTag](){return "FormData"}
    }
    function multipart(parts){
        const rows=[]
        const append=(name,value)=>{
            if(value===undefined)return
            if(value instanceof Blob)value={name:value.name??"blob",mimeType:value.type||"application/octet-stream",buffer:content.get(value)}
            if(value && typeof value==="object"){
                if(value.path!==undefined){
                    if(value.buffer!==undefined)throw new TypeError("Choose file bytes or path")
                    value={name:value.name,mimeType:value.mimeType,path:value.path}
                }else{
                    if(!(value.buffer instanceof Uint8Array))throw new TypeError("Expected multipart file bytes")
                    value={name:value.name,mimeType:value.mimeType,base64:__chBase64(value.buffer)}
                }
            }
            rows.push({name,value})
        }
        for(const [name,value] of parts instanceof FormData?parts:Object.entries(parts)){
            if(Array.isArray(value))for(const item of value)append(name,item)
            else append(name,value)
        }
        return rows
    }
    return {Blob,File,FormData,multipart}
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
    return __chDisposable(response)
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
        return __chDisposable(handle)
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
            return __chDisposable(handle)
        },
        groupEnd
    }
}

// Encode in iteration order before a JSON object crosses into Rust.
// Keep duplicate entries and exact spelling of pre-encoded strings.
function __chFields(fields){
    if(typeof fields==="string")return fields
    if(fields instanceof URLSearchParams)return fields.toString()
    const result=new URLSearchParams()
    for(const [key,input] of Object.entries(fields)){
        for(const value of Array.isArray(input)?input:[input]){
            if(value===undefined)continue
            if(!["string","number","boolean"].includes(typeof value))
                throw new TypeError("Expected a string, number or boolean field")
            result.append(key,String(value))
        }
    }
    return result.toString()
}

function __chRequestContext(raw,shared,defaults) {
    let disposed=false,activeFetches=0
    async function cancel(){
        if(activeFetches)await raw("api-fetch",{cancelPending:true})
    }
    const call=async(action,data)=>{
        if(disposed)throw new Error("API context disposed")
        return raw(action,data)
    }
    // A complete request has one public boundary, even when Rust
    // yields multiple times to deliver progress or cancellation.
    function fetch(input,options={}) {
        if(!defaults.reportApi)return perform(input,options)
        return defaults.reportApi("request",{url:typeof input==="string"?input:undefined,method:options.method},
            ()=>perform(input,options))
    }
    async function perform(input,options) {
        const opts={...options}
        const signal=opts.signal
        delete opts.signal
        __chCheckSignal(signal)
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
        else if(opts.data!==undefined && typeof opts.data!=="string"){
            // Serialize before crossing the JSON bridge so property order,
            // number formatting and toJSON are the script's own.
            const body=JSON.stringify(opts.data)
            if(body===undefined)throw new TypeError("Expected serializable request data")
            opts.jsonData=body
            delete opts.data
        }
        if(opts.params!==undefined)opts.params=__chFields(opts.params)
        if(opts.form instanceof FormData){
            const form=new URLSearchParams()
            for(const [name,value] of opts.form){
                if(typeof value!=="string")throw new TypeError("Use multipart for forms containing files")
                form.append(name,value)
            }
            opts.form=form
        }
        if(opts.form!==undefined)opts.form=__chFields(opts.form)
        if(opts.multipart)opts.multipart=__chMultipart(opts.multipart)
        // Keep the signal and its reason in this interpreter. Each
        // continuation consumes one ticket, never repeats the request
        // or copies its payload. Cancellation drops the Rust future.
        activeFetches++
        try{
            let row=await call("api-fetch",{url:String(url),options:opts,progress:true,interruptible:!!signal})
            while(row?.fetchTicket){
                const abort=!!signal?.aborted || disposed
                row=await raw("api-fetch",{fetchTicket:row.fetchTicket,abort})
            }
            if(signal?.aborted || disposed){
                if(row?.responseId)await raw("api-response-dispose",{responseId:row.responseId})
                __chCheckSignal(signal)
                throw new Error("API context disposed")
            }
            return __chApiResponse(row,call)
        }catch(error){
            __chCheckSignal(signal)
            throw error
        }finally{activeFetches--}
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
        return __chDisposable(handle)
    }
    async function stopHar(){if(active)await active.dispose()}
    const api={
        tracing:__chTracing(record,startHar,stopHar),
        _cancel:cancel,
        fetch,
        cookies:urls=>shared?shared.cookies(urls):call("api-cookies",{options:urls===undefined?{}:{urls:Array.isArray(urls)?urls:[urls]}}),
        addCookies:cookies=>shared?shared.addCookies(cookies):call("api-add-cookies",{options:{cookies}}),
        clearCookies:opts=>shared?shared.clearCookies(opts):call("api-clear-cookies",{options:__chCookieFilter(opts)}),
        storageState:opts=>shared?shared.storageState(opts):call("api-storage-state",{options:opts??{},path:opts?.path}),
        async dispose(){
            if(!disposed)await cancel()
            if(!disposed)await stopHar()
            if(!disposed && !shared)await call("api-dispose",{})
            disposed=true
        }
    }
    for(const name of ["get","head","delete","patch","post","put"])
        api[name]=(url,options)=>fetch(url,{...options,method:name.toUpperCase()})
    return __chDisposable(api)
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

function __chRequestFactory(host,open,defaults={}){
    return {async newContext(options={}){
        options=__chClientOptions({...defaults.request,...options})
        const requestContext=(await (open?open(options):host({action:"api-new",options}))).result
        const command=async(action,data)=>(await host({action,...data,requestContext})).result
        return __chRequestContext(command,undefined,defaults)
    }}
}
