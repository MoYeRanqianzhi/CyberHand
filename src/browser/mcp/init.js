// The page and its closures live in this interpreter. A host request
// resumes it only when a replacement method or callback is needed.
// Ordinary initialization ends without retaining a worker per tab.
async function __chInitialize(initialize) {
    await browser.info()
    const target=browser.page(args.tab)
    const methods={
        screenshot:"screenshot",pdf:"pdf",goto:"goto",reload:"reload",
        "go-back":"goBack","go-forward":"goForward","set-content":"setContent",
        title:"title",content:"content",snapshot:"snapshot","aria-snapshot":"ariaSnapshot",
        "emulate-media":"emulateMedia",resize:"setViewportSize","wait-for-url":"waitForURL",
        "wait-for-load-state":"waitForLoadState","wait-for-timeout":"waitForTimeout",
        "wait-for-network-idle":"waitForNetworkIdle"
    }
    const original={}
    for(const action of Object.keys(methods))original[action]=target[methods[action]]
    await initialize(target)
    const changed=Object.keys(methods).filter(action=>target[methods[action]]!==original[action])
    const events=target._events.active() || target.context()._events.active()
    let response={ready:true,changed,events}
    for(;;) {
        const command=await tools.pageHook(response)
        if(!command)return
        const {action,options}=command
        try {
            response={}
            if(!changed.includes(action)) {
                // Route and dialog callbacks must run in the interpreter
                // that owns their closures. Rust retains the complete
                // wire result, including browser and tab identities.
                await target._run(action,options)
                continue
            }
            const method=methods[action]
            if(action==="screenshot" || action==="pdf") {
                response.base64=__chBase64(await target[method](options))
            } else if(["goto","go-back","go-forward","reload"].includes(action)) {
                // Navigation returns a response handle. It must stay in
                // this interpreter even if a wrapper changes its value.
                if(action==="goto")await target.goto(options.url,options)
                else await target[method](options)
            } else if(action==="set-content")await target.setContent(options.html,options)
            else if(action==="wait-for-timeout")await target.waitForTimeout(options.ms)
            else if(action==="wait-for-load-state")await target.waitForLoadState(options.state,options)
            else if(action==="wait-for-url")await target.waitForURL(options.url,options)
            else response.value=await target[method](options)
        } catch(error) {
            response={error:String(error?.message??error).slice(0,2048)}
        }
    }
}
