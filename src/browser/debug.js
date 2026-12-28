// A debugger belongs to one context in one interpreter. Rust pins the
// browser, tab, source and pause identity for the public dashboard. The
// action stays here until resumed so another promise can drive the debugger.
function __chDebugger(send,delay,timeout){
    let armed,paused,observed=false,stream=false,sequence=0
    const calls=new Map()
    const api={
        pausedDetails:()=>paused?{title:paused.title,location:{...paused.location}}:null,
        async requestPause(){
            if(paused)throw new Error("Debugger is already paused")
            armed=true
        },
        resume:()=>resume(),
        next:()=>resume(true),
        async runTo(location){
            if(!location || typeof location.file!=="string" || !location.file ||
                [location.line,location.column].some(n=>n!==undefined && (!Number.isInteger(n)||n<1)))
                throw new TypeError("Expected a file and optional positive line and column")
            await resume({...location,file:location.file.replaceAll("\\","/")})
        },
        async _enable(){
            if(stream)return
            stream=true
            for(const call of calls.values())await report(call,"running")
        }
    }
    const events=__chEmitter(api,null,null,false,timeout,delay)
    const active=action=>stream || !!armed || (action==="pause" && observed)
    function matches(location){
        if(armed===true)return true
        return !!armed && location.file.replaceAll("\\","/").includes(armed.file)
            && (armed.line===undefined || armed.line===location.line)
            && (armed.column===undefined || armed.column===location.column)
    }
    async function report(call,status,error){
        if(!stream)return
        const update={...call,location:{...call.location},status,newLogEntries:[status+" "+call.title]}
        if(error)update.error=error.message??String(error)
        await events.emit("apicallsupdated",[update])
    }
    async function cleared(ticket,next){
        if(paused!==ticket)return
        paused=undefined
        armed=next
        try{await events.emit("pausedstatechanged")}
        finally{ticket.alarm.cancel()}
    }
    async function resume(next){
        const ticket=paused
        if(!ticket || ticket.resuming)throw new Error("Debugger is not paused")
        ticket.resuming=true
        try{
            await send("resume",{pauseId:ticket.id,tab:ticket.tab})
            await cleared(ticket,next)
        }finally{ticket.resuming=false}
    }
    async function hold(action,state,call,prepare){
        if(paused)throw new Error("Debugger is already paused")
        // Submit before the first asynchronous notification. The
        // interpreter can still identify the original user frame here.
        const {result}=await send("debug-hold",{command:action,tab:state.tab})
        const ticket={title:call.title,id:result.pauseId,tab:result.tab,alarm:delay(),
            location:{file:result.file,line:result.line,column:result.column}}
        paused=ticket
        try{
            await prepare()
            await events.emit("pausedstatechanged")
            // In-process resume wakes the timer immediately. A user may
            // also resume or step from the dashboard or a separate CLI.
            while(paused===ticket){
                await ticket.alarm.wait(300)
                if(paused!==ticket)break
                const {result:status}=await send("debug-status")
                if(!ticket.resuming && status.pauseId!==ticket.id)await cleared(ticket)
            }
            return ticket
        }catch(error){
            if(paused===ticket){
                try{await resume()}catch{paused=undefined}
            }
            throw error
        }
    }
    async function invoke(action,params,state,raw,execute){
        const location=__chCallLocation()
        const stop=action==="pause" || matches(location)
        if(!stop && !stream)return execute(params)
        if(stop)armed=undefined
        const title=action[0].toUpperCase()+action.slice(1).replaceAll("-"," ")
        const call={id:String(++sequence),title,location}
        calls.set(call.id,call)
        const prepare=async()=>{
            // Only an opted-in inspection stream needs the hit point.
            // Ordinary pause-on-next stops before any locator resolution.
            if(stream && ["click","dblclick","tap","hover","check","uncheck"].includes(action)){
                if(params.target){
                    const box=await raw("bounding-box",{target:params.target,timeout:params.timeout})
                    if(box)call.actionPoint={x:box.x+(params.position?.x??box.width/2),y:box.y+(params.position?.y??box.height/2)}
                }else if(Number.isFinite(params.x)&&Number.isFinite(params.y))call.actionPoint={x:params.x,y:params.y}
            }
            await report(call,"running")
        }
        try{
            if(stop){
                const ticket=await hold(action,state,call,prepare)
                params={...params,tab:ticket.tab,_resumedPause:ticket.id}
            }else await prepare()
            const result=action==="pause"?undefined:await execute(params)
            await report(call,"success")
            return result
        }catch(error){
            await report(call,"error",error)
            throw error
        }finally{calls.delete(call.id)}
    }
    return {api(){observed=true;return api},active,invoke}
}

// A connected context already has a debugger in the browser process.
// Use its real action points and statuses. Never install a second local
// hold around the command which the peer is about to suspend.
function __chChannelDebugger(wide,delay,timeout){
    let paused=null,subscribed=false,inspector=false,reading=false
    let stepping,skipResume=false
    const running=new Map()
    const same=(a,b)=>a?.title===b?.title && a?.location?.file===b?.location?.file
        && a?.location?.line===b?.location?.line && a?.location?.column===b?.location?.column
    const api={
        pausedDetails:()=>paused,
        requestPause:()=>control("requestPause"),
        resume:()=>control("resume"),
        next:()=>control("next"),
        runTo:location=>control("runTo",{location}),
        _enable:()=>control("enable")
    }
    const events=__chEmitter(api,null,null,false,timeout,delay)
    async function deliver(rows){
        for(const row of rows){
            if(row.event==="pausedstatechanged"){
                if(!row.value && skipResume){
                    skipResume=false
                    continue
                }
                // A single auto-waiting call can stop before resolution
                // and again at the input point if tracing is enabled
                // between the two. Step past only this same live call.
                // Repeated clicks on a loop's source line have new IDs.
                if(row.value && stepping){
                    const call=running.get(stepping)
                    stepping=undefined
                    if(call?.actionPoint && same(row.value,call)){
                        skipResume=true
                        try{await control("next")}
                        catch(error){skipResume=false;throw error}
                        continue
                    }
                }
                paused=row.value??null
                await events.emit(row.event)
            }else if(row.event==="apicallsupdated"){
                for(const item of row.value){
                    if(item.status==="running" && item.location){
                        if(running.size>=128)running.delete(running.keys().next().value)
                        running.set(item.id,item)
                    }else running.delete(item.id)
                }
                await events.emit(row.event,row.value)
            }
        }
    }
    async function control(method,args={}){
        subscribed=true
        if(method==="next" && paused){
            const matches=[...running.values()].filter(item=>!item.actionPoint && same(paused,item))
            stepping=matches.length===1?matches[0].id:undefined
        }
        await deliver(await wide("debugger-command",{...args,method}))
    }
    return {
        api:()=>api,
        active:()=>subscribed||inspector,
        async show(options){
            await wide("show-recorder",{options})
            inspector=true
        },
        // A cooperative command periodically gives the interpreter a
        // chance to dispatch events, even while its RPC is still paused.
        async drain(){
            if(!subscribed || reading)return
            reading=true
            try{await deliver(await wide("debugger-events"))}
            finally{reading=false}
        }
    }
}
