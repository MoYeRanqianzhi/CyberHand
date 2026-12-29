// The interpreter holds scoped IDs only. The Rust host resolves device
// grants, reads authorized workspace files and owns every socket.
function __chAndroid(host,delay,errors,session){
    const known=new Map()
    let defaultTimeout=30000
    const duration=ms=>{
        if(!Number.isFinite(ms)||ms<0)throw new TypeError("Expected a non-negative Android timeout")
        return ms
    }
    async function send(action,options){
        try{return (await host({...options,action:"android-"+action})).result}
        catch(error){throw new Error(error.error??error.message??String(error))}
    }
    function buffer(row){
        const data=__chBytes(row)
        data.toString=(encoding="utf8")=>encoding==="base64"?__chBase64(data):new TextDecoder(encoding).decode(data)
        return data
    }
    function file(data){
        if(typeof data==="string")return {filename:data}
        if(!(data instanceof Uint8Array))throw new TypeError("Expected an Android file or Uint8Array")
        return {base64:__chBase64(data)}
    }
    function device(row){
        let timeout,closing,closed=false
        const limit=()=>timeout??defaultTimeout
        const call=(action,options={})=>{
            if(closed)throw Error("Android device closed")
            return send(action,{...options,androidDevice:row.id})
        }
        const views=new Map(),sockets=new Set(),browsers=new Set()
        const api={
            model:()=>row.model,serial:()=>row.serial,isClosed:()=>closed,
            setDefaultTimeout(ms){timeout=duration(ms)},
            webViews:()=>Array.from(views.values(),v=>v.api),
            async webView({pkg,socketName},opts={}){
                if(!pkg && !socketName)throw new TypeError("Expected WebView package or socket name")
                const predicate=v=>(!pkg||pkg===v.pkg())&&(!socketName||socketName===v.socketName())
                return api.webViews().find(predicate)??await api.waitForEvent("webview",{...opts,predicate})
            },
            async launchBrowser(options={}){
                const {args,proxy,pkg,recordHar,recordVideo,...settings}=options
                const browser=await attach({...settings,androidLaunch:{args,proxy,pkg},options:{recordVideo}})
                const context=browser.context(undefined,options)
                try{
                    if(recordHar)await context._startHar(recordHar.path,recordHar,"context")
                    return context
                }catch(error){await browser.close();throw error}
            },
            async shell(command){
                const result=await call("shell",{command,_bytes:true})
                await refresh()
                return buffer(result)
            },
            async screenshot(opts={}){return buffer(await call("screenshot",{filename:opts.path,_bytes:true}))},
            async push(input,destination,opts={}){await call("push",{...file(input),destination,mode:opts.mode})},
            async installApk(input,opts={}){await call("install",{...file(input),args:opts.args})},
            async open(command){
                const {socket}=await call("open",{command})
                let ended=false,reading=false
                const stream={
                    async write(data){
                        if(ended)throw Error("Android socket closed")
                        if(!(data instanceof Uint8Array))throw new TypeError("Expected Android socket bytes")
                        await call("write",{socket,base64:__chBase64(data)})
                    },
                    async close(){
                        if(!ended)try{await call("end",{socket})}finally{await end()}
                    }
                }
                const emitter=__chEmitter(stream,null,null,false,limit,delay)
                async function end(){
                    if(ended)return
                    ended=true
                    sockets.delete(end)
                    await emitter.emit("close")
                }
                // Start reading when a consumer attaches, including when
                // registration follows a write. No idle timer or unbounded
                // incoming queue is needed on an unused stream.
                async function pump(){
                    if(reading||ended)return
                    reading=true
                    try{
                        while(!ended&&stream.listenerCount("data")){
                            const result=await call("read",{socket})
                            if(result.closed)return await end()
                            if(!ended&&!result.pending)await emitter.emit("data",buffer(result))
                        }
                    }catch(error){
                        if(!ended){
                            try{await emitter.emit("error",error)}finally{await end()}
                        }
                    }finally{reading=false}
                }
                for(const key of ["on","once","addListener","prependListener","prependOnceListener"]){
                    const register=stream[key]
                    stream[key]=(name,fn)=>{register(name,fn);if(name==="data")pump();return stream}
                }
                sockets.add(end)
                return stream
            },
            async close(){
                if(closed)return
                return closing??=(async()=>{
                    try{
                        for(const browser of Array.from(browsers))if(browser.isConnected()){
                            try{await browser.close()}catch(error){if(!/disconnected|no session named/.test(error.message))throw error}
                        }
                    }finally{
                        try{await call("close")}finally{await finish()}
                    }
                })()
            }
        }
        const events=__chEmitter(api,null,null,false,limit,delay)
        async function finish(){
            if(closed)return
            closed=true
            known.delete(row.id)
            for(const end of Array.from(sockets))await end()
            await update([])
            await events.emit("close",api)
        }
        async function attach(options){
            const browser=session(options.session)
            await browser.open({...options,browser:"chromium",androidDevice:row.id})
            browsers.add(browser)
            browser.once("disconnected",()=>{browsers.delete(browser)})
            return browser
        }
        function view(info){
            let page
            const api={
                pkg:()=>info.pkg,pid:()=>info.pid,socketName:()=>info.socketName,_socketName:()=>info.socketName,
                async page(){
                    if(!views.has(info.id))throw Error("Android WebView closed")
                    try{return await (page??=attach({androidView:info.id}).then(b=>b.context().pages()[0]))}
                    catch(error){page=undefined;throw error}
                }
            }
            const events=__chEmitter(api,null,null,false,limit,delay)
            return {api,events}
        }
        for(const info of row.views)views.set(info.id,view(info))
        async function update(rows){
            for(const [id,item] of Array.from(views))if(!rows.some(v=>v.id===id)){
                views.delete(id)
                await item.events.emit("close",item.api)
            }
            for(const info of rows)if(!closed&&!views.has(info.id)){
                const item=view(info)
                views.set(info.id,item)
                await events.emit("webview",item.api)
            }
        }
        async function refresh(){
            if(closed||closing)return
            await update(await call("views"))
        }
        api.waitForEvent=async(name,opts={})=>{
            const predicate=typeof opts==="function"?opts:opts.predicate
            const ms=duration(opts.timeout??limit()),end=ms?Date.now()+ms:Infinity
            let ready=false,result,issue
            const receive=async value=>{
                try{if(!ready&&(!predicate||await predicate(value))){result=value;ready=true}}
                catch(error){issue=error;ready=true}
            }
            api.on(name,receive)
            try{
                while(!ready){
                    if(closed)throw Error("Android device closed")
                    if(closing)await closing
                    else if(name==="webview")await refresh()
                    else if((await call("status")).closed)await finish()
                    if(ready)break
                    if(Date.now()>=end)throw new errors.TimeoutError("Timed out waiting for Android "+name)
                    await delay(Math.min(100,end-Date.now()))
                }
                if(issue)throw issue
                return result
            }finally{api.off(name,receive)}
        }
        return {api,update}
    }
    return {
        setDefaultTimeout(ms){defaultTimeout=duration(ms)},
        async devices(options={}){
            const rows=await send("devices",options)
            const result=[]
            for(const row of rows){
                if(known.has(row.id))await known.get(row.id).update(row.views)
                else known.set(row.id,device(row))
                result.push(known.get(row.id).api)
            }
            return result
        }
    }
}
