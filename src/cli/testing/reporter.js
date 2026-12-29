
// This interpreter has one synchronous host operation. Only configuration
// chosen by the operator can name an output file. A test or an imported
// archive supplies data, never code or a destination.
function __chReportConsole(){
    function log(...parts){
        const text=parts.map(v=>{
            if(v===null||typeof v!=="object")return String(v)
            try{return JSON.stringify(v)}catch{return String(v)}
        }).join(" ")+"\n"
        tools.report({op:"write",text})
    }
    return {log,info:log,debug:log,warn:log,error:log}
}
async function __chReport(Reporter){
    if(typeof Reporter!=="function")throw Error("Expected a default reporter class")
    // A serializer gets a data-only channel to its own editor request.
    // Ordinary reporters have no transport and retain their user options.
    const settings=args.serializer?{_send:value=>tools.report({op:"emit",value})}:args.settings
    const listener=new Reporter(settings)
    const v2=typeof listener.version==="function"&&listener.version()==="v2"
    let configured=false,begun=false
    const invoke=async(name,...params)=>{
        if(typeof listener[name]==="function")return await listener[name](...params)
    }
    let root,config
    const cases=new Map(),modes=new Map(),active=new Map()
    // Parent links are accessors. The interpreter can then keep the
    // mutable data graph acyclic while preserving object identity.
    function suite(parent,type,title,location,project,mode){
        const children=[]
        const node={get parent(){return parent},type,title,location,tests:[],suites:[],
            project:()=>project,
            titlePath:()=>parent?[...parent.titlePath(),title]:[title],
            entries:()=>children.slice(),
            allTests:()=>children.flatMap(child=>child.type==="test"?[child]:child.allTests())}
        modes.set(node,mode??modes.get(parent)??"default")
        if(parent){parent.suites.push(node);parent._append(node)}
        // Only retain the ordered list once. The public entries() method
        // returns a copy so a traversal cannot reorder later callbacks.
        Object.defineProperty(node,"_append",{value:entry=>children.push(entry)})
        return node
    }
    function projectSuite(name){
        const project=config.projects.find(p=>p.name===name)??{name}
        return root.suites.find(s=>s.title===name)??suite(root,"project",name,undefined,project,project.fullyParallel?"parallel":"default")
    }
    function register(row){
        let parent=projectSuite(row.project)
        const project=parent.project()
        const location={file:row.file,line:row.line,column:row.column}
        for(let i=0;i<row.titlePath.length-1;i++){
            const title=row.titlePath[i]
            parent=parent.suites.find(s=>s.title===title)??suite(parent,i?"describe":"file",title,
                i?location:{file:row.file,line:0,column:0},project,row.modes?.[i])
        }
        const results=[]
        const test={type:"test",title:row.title,get parent(){return parent},location,id:row.testId,results,
            tags:row.tags,locks:row.locks??[],annotations:row.annotations,timeout:row.timeout,
            retries:row.retries,repeatEachIndex:row.repeatEachIndex,
            expectedStatus:row.expectedStatus??(row.skip?"skipped":"passed"),
            titlePath:()=>[...parent.titlePath(),row.title],
            outcome(){
                const last=results.at(-1)
                if(!last||["skipped","interrupted"].includes(last.status))return "skipped"
                if(last.status!==test.expectedStatus)return "unexpected"
                return results.some(r=>r.status!=="skipped"&&r.status!==test.expectedStatus)?"flaky":"expected"
            },
            ok:()=>test.outcome()!=="unexpected"}
        parent.tests.push(test)
        parent._append(test)
        cases.set(row.testId,test)
    }
    // Send only a bounded list of case IDs and a typed disposition.
    // The host revalidates the affected projects before scheduling.
    async function preprocess(){
        let open=true,unsharded=false
        function check(){if(!open)throw Error("Preprocessing has ended")}
        function mark(action){
            return (item,reason)=>{
                check()
                if(item===root&&action==="exclude")throw Error("Cannot exclude the root suite")
                if(!modes.has(item)&&cases.get(item?.id)!==item)throw Error("Unknown test or suite")
                const tests=item.type==="test"?[item]:item.allTests()
                for(let i=0;i<tests.length;i+=128){
                    tools.report({op:"modify",ids:tests.slice(i,i+128).map(t=>t.id),action,reason})
                }
            }
        }
        const testRun={skip:mark("skip"),fixme:mark("fixme"),fail:mark("fail"),exclude:mark("exclude"),
            skipSharding(){check();unsharded=true},
            mode(item){check();if(!modes.has(item))throw Error("Expected a suite");return modes.get(item)}}
        try{await invoke("preprocess",{config,suite:root,testRun})}finally{open=false}
        return {unsharded}
    }
    async function begin(test,row){
        const result={workerIndex:row.workerIndex??-1,parallelIndex:row.parallelIndex??-1,
            retry:row.retry??0,startTime:new Date(row.startTime??Date.now()),duration:-1,
            status:"skipped",errors:[],stdout:[],stderr:[],steps:[],attachments:[],annotations:[]}
        test.results.push(result)
        active.set(test,{result,stack:[]})
        await invoke("onTestBegin",test,result)
    }
    async function step(test,row,enter){
        const {result,stack}=active.get(test)
        if(enter){
            const parent=row.id===undefined?stack.at(-1)?.entry:stack.find(s=>s.id===row.parentStepId)?.entry
            const entry={title:row.title,subtitle:row.subtitle,location:row.location,category:row.category??"test.step",
                params:row.params,group:row.group,get parent(){return parent},steps:[],duration:-1,annotations:[],attachments:[],
                startTime:new Date(row.startTime??result.startTime.getTime()),
                titlePath:()=>[...(parent?.titlePath()??[]),row.title]}
            ;(parent??result).steps.push(entry)
            stack.push({id:row.id,entry})
            await invoke("onStepBegin",test,result,entry)
        }else{
            const index=row.id===undefined?stack.length-1:stack.findIndex(s=>s.id===row.id)
            if(index<0)throw Error("Unbalanced step end")
            const {entry}=stack.splice(index,1)[0]
            entry.duration=row.duration??0
            entry.error=row.error??undefined
            entry.annotations=row.annotations??[]
            entry.attachments=row.attachments??[]
            await invoke("onStepEnd",test,result,entry)
        }
    }
    async function output(test,stream,value){
        const {result}=active.get(test)
        const chunk=value.text??value.buffer??value
        result[stream].push(chunk)
        await invoke(stream==="stdout"?"onStdOut":"onStdErr",chunk,test,result)
    }
    async function finish(test,row,replay){
        if(!active.has(test))await begin(test,row)
        const {result,stack}=active.get(test)
        if(replay){
            for(const name of ["stdout","stderr"])
                for(const chunk of row[name]??[])await output(test,name,chunk)
            const ends=[]
            for(const item of row.steps??[]){
                const depth=Math.max(1,item.titlePath?.length??1)
                while(ends.length>=depth)await step(test,ends.pop(),false)
                await step(test,item,true)
                ends.push(item)
            }
            while(ends.length)await step(test,ends.pop(),false)
        }
        // Timeouts can leave an active step without its JS finally block.
        while(stack.length)await step(test,{error:row.errors?.[0]},false)
        result.duration=row.duration??0
        result.status=row.status
        result.errors=row.errors??[]
        result.error=result.errors[0]
        result.attachments=row.attachments??[]
        result.annotations=row.annotations??test.annotations
        test.expectedStatus=row.expectedStatus??test.expectedStatus
        if(row.retries!==undefined)test.retries=row.retries
        test.annotations=result.annotations
        active.delete(test)
        await invoke("onTestEnd",test,result)
    }
    // A failed configuration can reach onEnd without any declarations.
    // Keep begin before error for the original two-argument reporter API.
    async function start(){
        if(begun)return
        begun=true
        root??=suite(undefined,"root","")
        if(v2)await invoke("onBegin",root)
        else await invoke("onBegin",config,root)
    }
    let reply={preprocess:typeof listener.preprocess==="function",
        printsToStdio:await invoke("printsToStdio")!==false}
    for(;;){
        const msg=tools.report({op:"next",...reply})
        reply={}
        const test=cases.get(msg.id)
        switch(msg.event){
            case "configure":
                // Preprocessing can change the suite before onBegin. The
                // project objects seen by onConfigure keep their identity.
                if(!configured){
                    config=__chFullConfig(msg.config)
                    if(v2)await invoke("onConfigure",config)
                    configured=true
                }
                cases.clear()
                modes.clear()
                root=suite(undefined,"root","")
                break
            case "load": for(const row of msg.rows)register(row);break
            case "files":{
                const parent=projectSuite(msg.project)
                for(const {title,file} of msg.files)suite(parent,"file",title,{file,line:0,column:0},parent.project())
                break
            }
            case "preprocess": reply=await preprocess();break
            case "begin": await start();break
            case "test": await begin(test,msg.row);break
            case "step": case "stepEnd": await step(test,msg.row,msg.event==="step");break
            case "stdio": await output(test,msg.stream,msg.text);break
            case "finish": case "replay": await finish(test,msg.row,msg.event==="replay");break
            case "server": await invoke(msg.stream==="stdout"?"onStdOut":"onStdErr",msg.text);break
            case "error": if(!v2)await start();await invoke("onError",msg.error);break
            case "end":{
                await start()
                const result={status:msg.status,duration:msg.duration,startTime:new Date(msg.startTime)}
                const change=await invoke("onEnd",result)
                if(change?.status!==undefined)reply.status=change.status
                break
            }
            case "exit": await invoke("onExit");return null
            default: throw Error("Unknown reporter event")
        }
    }
}
return await __chReport(__chModule0.default)
