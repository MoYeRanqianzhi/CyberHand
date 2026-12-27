// HTTP data crosses the interpreter boundary as values. Response handles
// address a body held by Rust and expire when the run ends.
function __chBase64(bytes) {
    return bytes.toBase64()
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
        async body(){
            if(disposed)throw new Error("API response disposed")
            const result=new Uint8Array(row.size)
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
                const data=opts.postData??input.postData()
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
    const api={
        fetch,
        cookies:urls=>shared?shared.cookies(urls):call("api-cookies",{options:urls===undefined?{}:{urls:Array.isArray(urls)?urls:[urls]}}),
        addCookies:cookies=>shared?shared.addCookies(cookies):call("api-add-cookies",{options:{cookies}}),
        clearCookies:opts=>shared?shared.clearCookies(opts):call("api-clear-cookies",{options:opts??{}}),
        storageState:opts=>shared?shared.storageState(opts):call("api-storage-state",{options:opts??{},path:opts?.path}),
        async dispose(){
            if(!disposed && !shared)await call("api-dispose",{})
            disposed=true
        }
    }
    for(const name of ["get","head","delete","patch","post","put"])
        api[name]=(url,options)=>fetch(url,{...options,method:name.toUpperCase()})
    return api
}

function __chRequestFactory(host){
    return {async newContext(options={}){
        const requestContext=(await host({action:"api-new",options})).result
        const command=async(action,data)=>(await host({action,...data,requestContext})).result
        return __chRequestContext(command)
    }}
}
