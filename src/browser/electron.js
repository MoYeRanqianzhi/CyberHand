// An Electron launch owns a normal browser session for renderer pages.
// Main-process handles use a different Rust store, even when both sides
// happen to represent the same application data.
async function __chElectron(browser,launch,options,attach,delay,errors) {
    const {recordHar,recordVideo,...settings}=options
    const meta=await launch({...settings,browser:"chromium",electron:true,options:{recordVideo}},async()=>{
        if(app.listenerCount("window")||app.listenerCount("console")||app.listenerCount("close"))await refresh()
    })
    const process=Object.freeze({pid:meta.pid})
    const context=browser.context(undefined,options)
    let after,closed=false,closing,known=context.pages()
    const app={
        context:()=>context,windows:()=>context.pages(),process:()=>process,isClosed:()=>closed,
        async firstWindow(opts={}){
            const first=context.pages()[0]
            return first??await app.waitForEvent("window",opts)
        },
        async browserWindow(page){
            if(!context.pages().includes(page))throw Error("Expected a live page in this application")
            return handle(await browser.action("electron-window",{tab:page.id()}))
        },
        async close(){
            if(closed)return
            return closing??=browser.close()
        }
    }
    const events=__chEmitter(app,null,null,false,()=>options.timeout,delay)
    async function finish(){
        if(closed)return
        closed=true
        known=[]
        await events.emit("close",app)
    }
    browser.once("disconnected",finish)
    function consoleMessage(row){
        const args=row.args.map(handle)
        return {text:()=>row.text,type:()=>row.type,
            args:()=>args,location:()=>row.location,timestamp:()=>row.timestamp,
            page:()=>null,worker:()=>null}
    }
    async function refresh(waitMs=0) {
        if(closed||closing)return
        let row
        const cursor=after
        try{row=await browser.action("electron-events",{after:cursor,waitMs,console:app.listenerCount("console")>0})}
        catch(error){
            if(closed||closing)return
            if(/browser disconnected|no session named/.test(error.message))return finish()
            throw error
        }
        // A concurrent waiter may have already drained these messages.
        if(after!==cursor || closed || closing)return
        after=row.after
        if(row.closed)return finish()
        if(row.windows.length!==known.length || row.windows.some(id=>!known.some(p=>p.id()===id))){
            await browser.info()
            const current=context.pages()
            const opened=current.filter(p=>!known.includes(p))
            known=current
            for(const page of opened)await events.emit("window",page)
        }
        for(const entry of row.messages)await events.emit("console",consoleMessage(entry))
    }
    // Poll only for an explicit pending wait. The bounded native wait
    // yields the browser session so the next action can open a window.
    app.waitForEvent=async(name,opts={})=>{
        const predicate=typeof opts==="function"?opts:opts.predicate
        const ms=opts.timeout??options.timeout??30000
        const end=ms?Date.now()+ms:Infinity
        let observed=false,result,issue
        const receive=async value=>{
            if(observed)return
            try{
                if(!predicate || await predicate(value)){observed=true;result=value}
            }catch(error){issue=error;observed=true}
        }
        app.on(name,receive)
        try{
            while(!observed){
                if(closed)throw Error("Electron application closed")
                if(closing)await closing
                else await refresh(Math.max(0,Math.min(125,end-Date.now())))
                if(!observed && Date.now()>=end)throw new errors.TimeoutError("Timed out waiting for "+name)
            }
            if(issue)throw issue
            return result
        }finally{app.off(name,receive)}
    }
    const handle=attach(app,async(action,params)=>{
        if(closed||closing)throw Error("Electron application closed")
        const value=await browser.action("electron-"+action,params)
        if(action==="handle-eval")await refresh()
        return value
    })
    try{
        await refresh()
        if(recordHar)await context._startHar(recordHar.path,recordHar,"context")
    }catch(error){await app.close();throw error}
    return app
}
