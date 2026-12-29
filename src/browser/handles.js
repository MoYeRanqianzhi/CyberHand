// The graph keeps repeated arguments and cycles intact. An object that
// looks like a handle is still data unless this interpreter registered it.
function __chHandles() {
    const handles=new Map()
    const binders=new WeakMap()
    // Keep an explicit whitelist in both realms. A page-provided type
    // tag must never resolve an arbitrary interpreter global.
    const types={i8:Int8Array,ui8:Uint8Array,ui8c:Uint8ClampedArray,i16:Int16Array,ui16:Uint16Array,i32:Int32Array,ui32:Uint32Array,f16:Float16Array,f32:Float32Array,f64:Float64Array,bi64:BigInt64Array,bui64:BigUint64Array}
    function decode(row,seen=[]){
        switch(row[0]){
            case "undefined":return undefined
            case "link":return seen[row[1]]
            case "date":return new Date(row[1])
            case "url":return new URL(row[1])
            case "regexp":return new RegExp(row[1],row[2])
            case "number":return Number(row[1])
            case "big":return BigInt(row[1])
            case "error":return Object.assign(new Error(row[2]),{name:row[1],stack:row[3]})
            case "buffer":return new Uint8Array(row[1]).buffer
            case "bytes":{
                const type=row[2]
                const Type=Object.hasOwn(types,type)?types[type]:Uint8Array
                return new Type(new Uint8Array(row[1]).buffer)
            }
            case "object":case "list":{
                const value=row[0]==="list"?[]:{}
                seen.push(value)
                for(const [key,entry] of row[1]){
                    let item=decode(entry,seen)
                    // Psychoscript data fields reject direct cycles.
                    // Accessors preserve back-references inside this run.
                    const descriptor=entry[0]==="link"?{get:()=>item,set:v=>{item=v}}:{value:item,writable:true}
                    Object.defineProperty(value,key,{...descriptor,enumerable:true,configurable:true})
                }
                return value
            }
            default:return row[1]
        }
    }
    function pack(value,callbacks){
        const seen=new Map(),refs=[]
        function encode(v){
            if(v===undefined)return ["undefined"]
            if(typeof v==="number" && (!Number.isFinite(v)||Object.is(v,-0)))return ["number",Object.is(v,-0)?"-0":String(v)]
            if(typeof v==="bigint")return ["big",String(v)]
            if(typeof v==="function" && callbacks){
                // Complete validation before registering anything in
                // the browser. Repeated references share a single name.
                if(!callbacks.has(v))callbacks.set(v,["channelBinding"])
                return callbacks.get(v)
            }
            if(typeof v==="function" || typeof v==="symbol")throw new TypeError("Unsupported evaluation argument")
            if(v===null || typeof v!=="object")return ["value",v]
            if(handles.has(v)){
                const entry=handles.get(v)
                if(entry.disposed)throw new Error("Handle disposed")
                return ["ref",refs.push(entry.id)-1]
            }
            if(v instanceof Date)return ["date",v.toISOString()]
            if(v instanceof URL)return ["url",v.href]
            if(v instanceof RegExp)return ["regexp",v.source,v.flags]
            if(v instanceof Error)return ["error",v.name,v.message,v.stack]
            if(v instanceof ArrayBuffer)return ["buffer",Array.from(new Uint8Array(v))]
            if(ArrayBuffer.isView(v)){
                const type=Object.keys(types).find(k=>v instanceof types[k])??"ui8"
                return ["bytes",Array.from(new Uint8Array(v.buffer,v.byteOffset,v.byteLength)),type]
            }
            if(seen.has(v))return ["link",seen.get(v)]
            seen.set(v,seen.size)
            return [Array.isArray(v)?"list":"object",Object.entries(v).map(([k,item])=>[k,encode(item)])]
        }
        return {arg:encode(value),handles:refs}
    }
    function attach(page,run,loc,register) {
        binders.set(page,handle)
        function handle(row){
            if(!row)return null
            // A FrameLocator walks a live selector chain. Once resolved,
            // pin the native handle to that frame even when the iframe
            // owner later stops matching the chain.
            if(row.frameId && page._frameId?.()!==row.frameId){
                const frame=page._resolveFrame(row.frameId)
                if(!frame)throw new Error("Frame detached")
                return binders.get(frame)(row)
            }
            const target=[{by:"handle",value:row.id}]
            const obj=row.element?loc(target):{}
            const ref={id:row.id,element:row.element,disposed:false}
            handles.set(obj,ref)
            function alive(){if(ref.disposed)throw new Error("Handle disposed")}
            Object.assign(obj,{
                asElement:()=>row.element?obj:null,
                async dispose(){
                    if(ref.disposed)return
                    ref.disposed=true
                    if(!page.isClosed())await run("handle-dispose",{handle:row.id})
                },
                evaluate(fn,arg,options){alive();return evaluate(fn,arg,{handle:row.id},options)},
                evaluateHandle(fn,arg,options){alive();return evaluate(fn,arg,{handle:row.id,remote:true},options)},
                async getProperty(name){
                    alive()
                    return handle(await run("handle-property",{handle:row.id,name}))
                },
                async getProperties(){
                    alive()
                    const entries=await run("handle-properties",{handle:row.id})
                    return new Map(entries.map(([name,data])=>[name,handle(data)]))
                },
                async jsonValue(){
                    alive()
                    if(row.type==="undefined")return undefined
                    if(row.type==="number" && typeof row.preview==="string")return Number(row.preview)
                    if(row.type==="bigint")return BigInt(row.preview.slice(0,-1))
                    return decode(await run("handle-json",{handle:row.id}))
                },
                toString:()=>row.element?"JSHandle@node":row.preview==null?"JSHandle@"+row.type:"JSHandle:"+row.preview
            })
            if(row.element){
                selectors(obj)
                obj.contentFrame=()=>page._contentFrame(target)
                obj.ownerFrame=async()=>{
                    alive()
                    // The channel parent may be the frame that initiated
                    // the lookup. Ask the peer for the actual DOM owner.
                    if(row.frameId===undefined)return page._resolveFrame(await run("handle-owner-frame",{handle:row.id}))
                    return row.frameId?page._resolveFrame(row.frameId):page.mainFrame()
                }
                obj.waitForElementState=async(state,opts)=>{
                    alive()
                    if(!["visible","hidden","enabled","disabled","editable","stable"].includes(state))
                        throw new TypeError("Unknown element state")
                    await obj.waitFor({...opts,state})
                }
            }
            return __chDisposable(obj)
        }
        async function evaluate(fn,arg,opts={},options={}){
            if(!options || typeof options!=="object" || Array.isArray(options))throw new TypeError("Expected evaluation options")
            const callbacks=options.exposeFunctions?new Map():undefined
            const data={...opts,signal:options.signal??opts.signal,...pack(arg,callbacks),code:typeof fn==="function"?fn.toString():String(fn),expression:typeof fn!=="function"}
            if(callbacks?.size){
                if(!register || data.expression)throw new TypeError("Passing callbacks requires a page function")
                data.evaluationBindings=[]
                for(const [callback,row] of callbacks){
                    const name=await register(callback)
                    data.evaluationBindings.push(name)
                    row.push(name)
                }
            }
            const result=await run(opts.wait?"handle-wait":"handle-eval",data)
            if(opts.wait && opts.target)return
            return opts.remote||opts.wait?handle(result):decode(result)
        }
        function selectors(owner){
            // These are selector APIs, including when scoped to a
            // retained ElementHandle. List methods must include hidden
            // nodes even in a context that filters Locator results.
            const query=(selector,mode)=>loc(owner.locator(selector)._steps,mode)
            owner.$=async(selector,opts={})=>handle(await query(selector,"one")._run("handle-node",{...opts,optional:true}))
            owner.$$=selector=>query(selector,"all").elementHandles()
            owner.$eval=(selector,fn,arg,opts)=>query(selector,"one").evaluate(fn,arg,opts)
            owner.$$eval=(selector,fn,arg)=>query(selector,"all").evaluateAll(fn,arg)
            owner.waitForSelector=async(selector,opts={})=>{
                if(opts.visibility!==undefined || (opts.waitFor!==undefined && opts.waitFor!=="visible"))
                    throw new TypeError("Use options.state for waitForSelector")
                const item=query(selector,"one")
                const state=opts.state===undefined?"visible":opts.state
                if(["hidden","detached"].includes(state)){
                    await item.waitFor(opts)
                    return null
                }
                if(state!=="visible" && state!=="attached")throw new TypeError("state: expected one of (attached|detached|visible|hidden)")
                return handle(await item._run("handle-node",{...opts,state,optional:false}))
            }
        }
        page.evaluateHandle=(fn,arg,options)=>evaluate(fn,arg,{remote:true},options)
        page.evaluate=(fn,arg,options)=>evaluate(fn,arg,{},options)
        // App inspectors have a JavaScript realm but no DOM.
        if(!loc)return handle
        selectors(page)
        // Tag handles retain the concrete element in its original
        // document even if a later insertion has identical content.
        const addTag=async(action,{content,url,path,type,timeout,signal}={})=>{
            if([content,url,path].filter(v=>v!==undefined).length!==1)
                throw new TypeError("Specify one of content, url or path")
            return handle(await run(action,{content,url,filename:path,type,timeout,signal,remote:true}))
        }
        page.addScriptTag=opts=>addTag("add-script",opts)
        page.addStyleTag=opts=>addTag("add-style",opts)
        page._frameOwner=async child=>handle(await run("handle-frame-owner",{child}))
        page._chooserElement=async chooserId=>handle(await run("handle-chooser",{chooserId}))
        page.waitForFunction=(fn,arg,opts)=>evaluate(fn,arg,{...opts,wait:true})
        return (locator,target,query)=>{
            locator.elementHandle=async opts=>handle(await locator._run("handle-node",opts))
            locator.elementHandles=async()=> (await locator._run("handle-nodes")).map(handle)
            locator.evaluate=(fn,arg,opts)=>evaluate(fn,arg,{...opts,target,_selectorQuery:query},opts)
            locator.evaluateHandle=(fn,arg,opts)=>evaluate(fn,arg,{...opts,target,remote:true},opts)
            locator.evaluateAll=(fn,arg,opts)=>evaluate(fn,arg,{...opts,target,all:true,_selectorQuery:query},opts)
            locator.waitForFunction=(fn,arg,opts)=>evaluate(fn,arg,{...opts,target,wait:true},opts)
        }
    }
    // The inverse direction of evaluate uses the same value graph.
    // Opaque remote references remain local to their owning execution world.
    // Reuse the same handle identity map as evaluateHandle, including
    // the frame or worker that owns the original console argument.
    attach.console=(owner,rows)=>rows.map(binders.get(owner))
    // Matching by element identity is essential for duplicate values.
    // Only handles registered in this interpreter can nominate a node.
    attach.selection=values=>{
        const items=values==null?[]:Array.isArray(values)?values:[values]
        if(!items.some(item=>handles.has(item)))return {values:items}
        return {optionHandles:items.map(item=>{
            const entry=handles.get(item)
            if(!entry?.element)throw new TypeError("Expected a list of option element handles")
            if(entry.disposed)throw new Error("Handle disposed")
            return entry.id
        })}
    }
    attach.pack=pack
    attach.decode=decode
    return attach
}
