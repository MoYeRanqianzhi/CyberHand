// Fixture descriptors keep their identity across tests. Each invocation
// has its own test cache and reads only the worker fixtures it needs.
// A suspended use() holds the fixture's lexical state until teardown.
function __chFixtures(api,signal,browserDefaults,phase,locations){
    const workers=new Map(),cleanup=[],params=new Map(),layers=new Map()
    const system=Object.create(null)
    const optionNames=["acceptDownloads","baseURL","bypassCSP","clientCertificates","colorScheme","contrast",
        "deviceScaleFactor","extraHTTPHeaders","forcedColors","geolocation","hasTouch","httpCredentials",
        "ignoreHTTPSErrors","isMobile","javaScriptEnabled","locale","locateOnlyVisible","offline","permissions","proxy",
        "reducedMotion","screen","serviceWorkers","storageState","strictSelectors","timezoneId","userAgent","viewport"]
    const workerOptions=["browserName","defaultBrowserType","headless","channel","launchOptions","connectOptions","preset","reuseContext"]
    const requestOptions=["baseURL","extraHTTPHeaders","httpCredentials","ignoreHTTPSErrors","proxy","storageState","userAgent","clientCertificates"]
    function dependencies(fn){
        const source=String(fn)
        if(!params.has(source))params.set(source,signal({event:"dependencies",source}))
        return params.get(source)
    }
    function describe(layer){
        if(layers.has(layer))return layers.get(layer)
        const entries=new Map()
        for(const [name,input] of Object.entries(layer)){
            const pair=Array.isArray(input)&&input.length===2&&input[1]!==null&&typeof input[1]==="object"&&
                ["scope","auto","option","timeout","title","box"].some(k=>Object.hasOwn(input[1],k))
            const [value,options]=pair?input:[input,{}]
            if(options.scope!==undefined && !["worker","test"].includes(options.scope))throw new Error("Invalid fixture scope for "+name)
            if(options.timeout!==undefined && (!Number.isInteger(options.timeout)||options.timeout<0||options.timeout>4294967295))
                throw new TypeError("Invalid fixture timeout for "+name)
            if(options.title!==undefined && typeof options.title!=="string")throw new TypeError("Invalid fixture title for "+name)
            if(options.box!==undefined && ![true,false,"self"].includes(options.box))throw new TypeError("Invalid fixture box for "+name)
            if(options.auto!==undefined && ![false,true,"all-hooks-included"].includes(options.auto))
                throw new TypeError("Invalid auto setting for "+name)
            if(options.option!==undefined && typeof options.option!=="boolean")throw new TypeError("Invalid option setting for "+name)
            entries.set(name,{value,options,pair,location:locations.get(layer)})
        }
        layers.set(layer,entries)
        return entries
    }
    async function unwind(stack,info){
        while(stack.length){
            try{await stack.pop()()}catch(error){info._record(error)}
        }
    }
    function scope(item,info,hook){
        const tests=new Map(),teardown=[]
        const {config,project,parallelIndex,workerIndex}=info??{project:{use:{}}}
        const workerInfo={config,project,parallelIndex,workerIndex}
        const options={...project.use}
        for(const group of item.groups)for(const [name,entry] of describe(group.use)){
            // An undefined option resets a group override. A fixture
            // function must still be able to ask for its prior value.
            if(typeof entry.value!=="function")
                options[name]=entry.value===undefined?project.use[name]:entry.value
        }
        function capture(value,name){
            const {mode,...settings}=typeof value==="string"?{mode:value}:value
            const {retry}=info
            const failed=()=>info.status!=="skipped"&&info.status!==info.expectedStatus
            const always=mode==="on"||mode==="on-first-retry"||mode==="on-all-retries"||
                mode==="retain-on-failure-and-retries"&&retry>0
            const keep=()=>always || failed()
            if(!["on","off","on-first-retry","on-all-retries","retain-on-failure","retain-on-first-failure",
                "retain-on-failure-and-retries","only-on-failure","on-first-failure"].includes(mode))
                throw new Error("Unknown "+name+" mode")
            if(mode==="off"||mode==="on-first-retry"&&retry!==1||mode==="on-all-retries"&&retry===0||
                (mode==="retain-on-first-failure"||mode==="on-first-failure")&&retry!==0)return
            return {settings,keep,always}
        }
        // Write artifacts directly through the workspace bridge. Passing
        // recordings back through JavaScript would duplicate large files
        // and exceed the interpreter's bounded message size.
        async function artifact(name,filename,contentType,save){
            const path=info.outputPath(filename)
            await save(path)
            info.attachments.push({name,path,contentType})
        }
        const watched=new Set(),traced=new Set()
        let contexts=0,reused
        // The runner also records tests with no browser fixture. It
        // decides retention after the last hook, including early closes.
        function configureTrace(value){
            const trace=capture(value,"trace")
            if(trace)signal({event:"trace",always:trace.always,attachments:trace.settings.attachments!==false})
            return trace
        }
        async function tracing(owner,value,prefix){
            if(traced.has(owner))return
            const trace=configureTrace(value)
            if(!trace)return
            traced.add(owner)
            const {screenshots=true,snapshots=true,sources=true,coverage=trace.settings._coverage}=trace.settings
            await owner.tracing.start({title:info.title,screenshots,snapshots,sources,coverage})
            let stopped=false
            async function finish(){
                if(stopped || owner.isClosed?.())return
                stopped=true
                owner.off?.("beforeclose",finish)
                await owner.tracing.stop({_deferTrace:true,_tracePrefix:prefix})
            }
            owner.once?.("beforeclose",finish)
            teardown.push(finish)
        }
        // A worker browser can serve multiple tests. Limit the observer
        // to this scope, including contexts closed within the test body.
        async function watch(promise){
            const browser=await promise
            if(watched.has(browser) || !options.trace || options.trace==="off")return browser
            watched.add(browser)
            const attach=ctx=>tracing(ctx,options.trace,contexts++?"context-"+contexts+"-":"")
            browser.prependListener("context",attach)
            teardown.push(()=>browser.off("context",attach))
            return browser
        }
        const read=(keys,source)=>{
            const values={}
            for(const key of keys)if(source[key]!==undefined)values[key]=source[key]
            return values
        }
        const defaults={browserName:options.defaultBrowserType??"chromium",defaultBrowserType:"chromium",
            headless:true,launchOptions:{},contextOptions:{},actionTimeout:0,navigationTimeout:0,testIdAttribute:"data-testid",
            trace:"off",video:"off",screenshot:"off",reuseContext:false,
            acceptDownloads:true,bypassCSP:false,colorScheme:"light",contrast:"no-preference",forcedColors:"none",
            hasTouch:false,ignoreHTTPSErrors:false,isMobile:false,javaScriptEnabled:true,locale:"en-US",
            locateOnlyVisible:false,offline:false,reducedMotion:"no-preference",serviceWorkers:"allow",
            strictSelectors:false,viewport:{width:1280,height:720}}
        function registrations(definitions){
            const map=new Map()
            function add(name,entry,worker){
                const previous=map.get(name)
                const scope=entry.pair?(entry.options.scope??"test"):entry.options.scope
                if(previous && scope!==undefined && previous.worker!==(scope==="worker"))
                    throw new Error("Cannot change fixture scope for "+name)
                if(previous && entry.pair && (entry.options.auto??false)!==(previous.settings.auto??false))
                    throw new Error("Cannot change automatic fixture mode for "+name)
                if(previous && entry.options.option!==undefined && entry.options.option!==!!previous.settings.option)
                    throw new Error("Cannot change fixture option mode for "+name)
                // Preserve the fixture's identity for caching. Plain
                // overrides inherit the registration's execution settings.
                // Visibility is local to this declaration, so overriding
                // a boxed fixture makes the replacement visible by default.
                const settings=entry.pair?entry.options:{...previous?.settings,box:undefined,...entry.options}
                map.set(name,{name,entry,previous,settings,worker:scope===undefined?(previous?.worker??worker):scope==="worker"})
            }
            for(const name of [...optionNames,...workerOptions,...Object.keys(defaults),"playwright","browser","context","request","page","mount"]){
                if(map.has(name))continue
                system[name]??={options:{option:!["browser","context","request","page","mount","playwright"].includes(name)},builtin:true}
                add(name,system[name],workerOptions.includes(name)||name==="browser"||name==="playwright")
            }
            for(const layer of definitions)
                for(const [name,entry] of describe(layer))add(name,entry,false)
            // A configured option replaces its default. An explicit
            // undefined in test.use restores the project value.
            for(const [name,record] of map){
                if(record.entry.builtin)continue
                if(record.settings.option && options[name]!==undefined)
                    add(name,{value:options[name],options:{}},record.worker)
            }
            for(const g of item.groups)for(const [name,entry] of describe(g.use)){
                if(g!==item.groups[0] && map.get(name)?.worker)
                    throw new Error("Set worker fixture "+name+" at the file or project level")
                if(entry.value!==undefined && (!map.get(name)?.entry.builtin || typeof entry.value==="function"))
                    add(name,entry,false)
            }
            return map
        }
        const primary=registrations(item.definitions)
        // Discovery uses the same overrides as execution, but never calls
        // a fixture. Resolve a self-reference against its previous layer
        // and follow other references through the final registration.
        if(!info){
            function validate(map,fn,title){
                const complete=new Set(),path=[]
                function visit(record){
                    if(complete.has(record))return
                    if(path.includes(record))throw new Error("Fixture cycle: "+[...path,record].map(x=>x.name).join(" -> "))
                    path.push(record)
                    if(typeof record.entry.value==="function")check(record.entry.value,record.name,record.worker,record)
                    path.pop()
                    complete.add(record)
                }
                function check(callback,owner,workerOnly,record){
                    for(const name of dependencies(callback)){
                        const dep=record?.name===name?record.previous:map.get(name)
                        if(!dep)throw new Error("Unknown fixture "+name+" required by "+owner)
                        if(workerOnly&&!dep.worker)throw new Error("Worker scope "+owner+" cannot depend on test fixture "+name)
                        visit(dep)
                    }
                }
                for(const record of map.values())visit(record)
                check(fn,title,false)
            }
            validate(primary,item.fn,item.title)
            for(const group of item.groups){
                for(const key of ["beforeEach","beforeAll","afterEach","afterAll"])for(const hook of group[key])
                    validate(hook.definitions===item.definitions?primary:registrations(hook.definitions),hook.fn,hook.title)
                for(const m of group.modifiers)if(typeof m.condition==="function")validate(primary,m.condition,m.name)
            }
            return
        }
        // Test-scoped defaults also apply to manual newContext calls.
        // Filter the independent HTTP client's settings to avoid passing
        // it page-only options or artifact paths. A new case replaces
        // each layer instead of leaving fields from a previous case.
        function install(context,values){
            browserDefaults.context=context
            browserDefaults.request=read(requestOptions,context)
            browserDefaults.actionTimeout=values.actionTimeout
            browserDefaults.navigationTimeout=values.navigationTimeout
            api.selectors.setTestIdAttribute(values.testIdAttribute??defaults.testIdAttribute)
        }
        async function combined(map,get,fields){
            const context=await get("contextOptions")
            if(!context || typeof context!=="object" || Array.isArray(context))
                throw new TypeError("Expected contextOptions object")
            const settings={...context}
            // Only explicit options or fixture overrides should replace
            // the host preset. A fixture's implicit value is a fallback.
            for(const key of fields)if(options[key]!==undefined || !map.get(key).entry.builtin){
                const value=await get(key)
                if(value!==undefined)settings[key]=value
            }
            return settings
        }
        async function build(record,map,workerOnly,chain){
            const {name,entry,worker}=record
            if(workerOnly&&!worker)throw new Error("Test fixture "+name+" cannot be used in worker scope")
            if(chain.includes(entry))throw new Error("Fixture cycle at "+name)
            const cache=worker?workers:tests
            const observe=name==="browser" && entry.builtin && !workerOnly
            if(cache.has(entry))return observe?watch(cache.get(entry)):cache.get(entry)
            const dispose=worker?cleanup:teardown
            const get=key=>{
                const dep=key===name?record.previous:map.get(key)
                if(!dep)throw new Error("Unknown fixture "+key+" required by "+name)
                return build(dep,map,worker,[...chain,entry])
            }
            const resolve=async keys=>{
                const result=Object.create(null)
                for(const key of keys)result[key]=await get(key)
                return result
            }
            async function start(){
                if(!entry.builtin){
                    if(typeof entry.value!=="function")return entry.value
                    const deps=await resolve(dependencies(entry.value))
                    // Observe rejection immediately, including an exception
                    // between the first use() and its caller awaiting it.
                    let ready,fail,release,called=false,finished=false,issue
                    const setup=new Promise((yes,no)=>{ready=yes;fail=no})
                    const held=new Promise(yes=>{release=yes})
                    function use(value){
                        if(called)throw new Error(name+" called use() more than once")
                        called=true
                        ready(value)
                        return held
                    }
                    // Setup and teardown share a fixture budget. Nothing
                    // between use() and its release belongs to that budget.
                    const {timeout,title,box}=record.settings
                    const budget={timeout:timeout??(worker?project.timeout:undefined)}
                    const label="Fixture "+JSON.stringify(title||name)
                    const run=(part,fn)=>phase(label,"fixture",entry.location,box,budget,part,fn)
                    let task
                    const value=await run("setup",()=>{
                        task=Promise.resolve().then(()=>entry.value(deps,use,worker?workerInfo:info)).then(()=>{
                            if(!called)fail(new Error(name+" finished without calling use()"))
                            else if(!finished)issue=new Error(name+" must await use()")
                        },error=>{if(called)issue=error;else fail(error)})
                        return setup
                    })
                    dispose.push(()=>run("teardown",async()=>{
                        finished=true
                        release()
                        await task
                        if(issue!==undefined)throw issue
                    }))
                    return value
                }
                // A suite hook has its own disposable fixture scope.
                // A built-in page or context must live with the test
                // that owns its trace, video and recovery settings.
                if(hook && (name==="page" || name==="context"))
                    throw new Error("The "+name+" fixture is unavailable in "+hook+". Use browser.newContext() or a per-test hook.")
                if(name==="playwright")return api
                if(name==="browser"){
                    const launch=await resolve(workerOptions)
                    const type=api[launch.browserName]
                    if(!type?.launch)throw new Error("Unknown browser "+launch.browserName)
                    // Connecting uses the same Rust endpoint grant as a
                    // standalone script. Never launch a local substitute
                    // after a refused or failed connection.
                    const remote=launch.connectOptions
                    if(remote!==undefined && (!remote || typeof remote!=="object" || Array.isArray(remote)))
                        throw new TypeError("Expected connectOptions object")
                    const browser=remote===undefined
                        ?await type.launch({...launch.launchOptions,headless:launch.headless,channel:launch.channel,
                            preset:launch.preset??launch.launchOptions.preset})
                        :await type.connect({...remote,preset:launch.preset??remote.preset})
                    dispose.push(async()=>{if(browser.isConnected())await browser.close()})
                    return browser
                }
                if(name==="context"||name==="request"){
                    const settings=await combined(map,get,name==="request"?requestOptions:optionNames)
                    if(name==="request"){
                        const client=await api.request.newContext(read(requestOptions,settings))
                        dispose.push(()=>client.dispose())
                        await tracing(client,await get("trace"),"api-")
                        return client
                    }
                    const browser=await get("browser")
                    const policy=await get("video")
                    const video=capture(policy,"video")
                    const screenshot=capture(await get("screenshot"),"screenshot")
                    if(video)settings.recordVideo={size:video.settings.size,fps:video.settings.fps,
                        showActions:video.settings.show?.actions}
                    // Reuse is per connection. A recording policy needs
                    // fresh video ownership even on a non-recorded retry.
                    const reuse=await get("reuseContext")
                    if(typeof reuse!=="boolean")throw new TypeError("Expected boolean reuseContext")
                    const checkout=reuse && (policy.mode??policy)==="off" && !settings.recordVideo
                    const context=checkout?await browser.newContextForReuse(settings):await browser.newContext(settings)
                    if(checkout)reused=context
                    const movies=new Set()
                    if(video)context.on("page",page=>{if(page.video())movies.add(page.video())})
                    dispose.push(async()=>{
                        if(video)for(const page of context.pages())if(page.video())movies.add(page.video())
                        if(checkout)await context.release()
                        else await context.close()
                        if(video?.keep()){
                            let n=0
                            for(const movie of movies)
                                await artifact("video","video-"+(++n)+".webm","video/webm",path=>movie.saveAs(path))
                        }
                    })
                    await tracing(context,await get("trace"),"")
                    if(screenshot)dispose.push(async()=>{
                        if(!screenshot.keep()||context.isClosed())return
                        let n=0
                        for(const page of context.pages()){
                            if(page.isClosed())continue
                            await artifact("screenshot","screenshot-"+(++n)+".png","image/png",
                                path=>page.screenshot({...screenshot.settings,type:"png",path}))
                        }
                    })
                    const timeout=await get("actionTimeout"),navigation=await get("navigationTimeout")
                    if(timeout)context.setDefaultTimeout(timeout)
                    if(navigation)context.setDefaultNavigationTimeout(navigation)
                    return context
                }
                if(name==="mount"){
                    // The project owns the gallery and its rendering framework.
                    // A new story starts in a fresh document. Updates stay in
                    // that document so the gallery can retain component state.
                    const gallery=await get("baseURL"),page=await get("page")
                    return async(story,props)=>{
                        if(!gallery)throw new Error("mount() requires baseURL to point to a component gallery")
                        await page.goto(gallery)
                        const render=next=>page.evaluate(async params=>{
                            if(typeof window.mount!=="function")throw new Error("Gallery page is missing window.mount()")
                            await window.mount(params)
                        },{story,props:next},{exposeFunctions:true})
                        await render(props)
                        const root=page.locator("#root")
                        root.update=render
                        root.unmount=()=>page.evaluate(async()=>{await window.unmount?.()})
                        return root
                    }
                }
                if(name==="page"){
                    const context=await get("context")
                    if(context===reused && context.pages().length)return context.pages()[0]
                    return context.newPage()
                }
                if(options[name]!==undefined)return options[name]
                if(name==="headless" || name==="channel")return (await get("launchOptions"))[name]??defaults[name]
                if(optionNames.includes(name)){
                    const value=(await get("contextOptions"))[name]
                    // A null viewport explicitly requests the system size.
                    if(value!==undefined)return value
                }
                return defaults[name]
            }
            const promise=start()
            cache.set(entry,promise)
            return observe?watch(promise):promise
        }
        return {
            // Reading a suspended case must never start an unused page
            // fixture or replace a failed setup with a fresh browser.
            page:()=>tests.get(primary.get("page").entry),
            // A modifier may use a browser before the automatic
            // fixtures run. Replace the previous case's defaults first,
            // without starting any test-scoped dependencies.
            prepare(){
                if(options.trace && options.trace!=="off")configureTrace(options.trace)
                browserDefaults.launch={...options.launchOptions,...read(["headless","channel"],options)}
                install({...options.contextOptions,...read(optionNames,options)},options)
            },
            async auto(workerOnly=false){
                const get=name=>build(primary.get(name),primary,workerOnly,[])
                if(workerOnly){
                    browserDefaults.launch={...await get("launchOptions"),headless:await get("headless"),channel:await get("channel")}
                }else if(!hook){
                    install(await combined(primary,get,optionNames),{
                        actionTimeout:await get("actionTimeout"),navigationTimeout:await get("navigationTimeout"),
                        testIdAttribute:await get("testIdAttribute")
                    })
                }
                for(const record of primary.values()){
                    const {auto}=record.settings
                    if(!auto || (workerOnly && !record.worker))continue
                    if(hook && !record.worker && auto!=="all-hooks-included")continue
                    await build(record,primary,workerOnly,[])
                }
            },
            workerOnly:fn=>dependencies(fn).every(name=>primary.get(name)?.worker),
            async invoke(fn,definitions=item.definitions){
                const map=definitions===item.definitions?primary:registrations(definitions)
                const values=Object.create(null)
                for(const key of dependencies(fn)){
                    if(!map.has(key))throw new Error("Unknown fixture "+key)
                    values[key]=await build(map.get(key),map,false,[])
                }
                return fn(values,info)
            },
            close:()=>unwind(teardown,info)
        }
    }
    return {scope,close:info=>unwind(cleanup,info)}
}
