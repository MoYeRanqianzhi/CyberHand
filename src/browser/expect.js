// Each script or workflow owns its defaults, extensions and soft failures.
// Match failures name the assertion without printing page or request data.
function __chExpect(delay,host) {
    let snapshots=__chSnapshots(host,delay)
    let test
    const failures=[]
    const own=(obj,key)=>Object.prototype.hasOwnProperty.call(obj,key)
    const pattern=(text,re)=>typeof text==="string" && new RegExp(re.source,re.flags).test(text)
    const near=(actual,want,digits=2)=>typeof actual==="number" &&
        (actual===want || Math.abs(actual-want)<0.5*Math.pow(10,-digits))
    class Asymmetric {
        constructor(test){this.test=test}
    }
    function instance(value,type){
        if(type===String || type===Number || type===Function || type===Boolean || type===BigInt || type===Symbol)
            return typeof value===type.name.toLowerCase() || value instanceof type
        return type===Object ? typeof value==="object" : value instanceof type
    }
    // Pair the active path, not every previously compared object. Reused
    // values in a tree need not share the same object identity.
    function same(a,b,strict=false,partial=false,path=[]){
        if(b instanceof Asymmetric)return b.test(a)
        if(Object.is(a,b))return true
        if(!a||!b||typeof a!=="object"||typeof b!=="object")return false
        if(strict && Object.getPrototypeOf(a)!==Object.getPrototypeOf(b))return false
        if(a instanceof Date || b instanceof Date)return a instanceof Date && b instanceof Date && a.getTime()===b.getTime()
        if(a instanceof RegExp || b instanceof RegExp)return a instanceof RegExp && b instanceof RegExp && String(a)===String(b)
        if(a instanceof Error || b instanceof Error)return a instanceof Error && b instanceof Error && a.message===b.message
        if(a instanceof ArrayBuffer || b instanceof ArrayBuffer)
            return a instanceof ArrayBuffer && b instanceof ArrayBuffer && same(new Uint8Array(a),new Uint8Array(b),true)
        if(Array.isArray(a)!==Array.isArray(b))return false
        if(Array.isArray(a) && (strict||partial) && a.length!==b.length)return false
        for(const pair of path)if(pair[0]===a || pair[1]===b)return pair[0]===a && pair[1]===b
        const next=path.concat([[a,b]])
        const equal=(left,right)=>same(left,right,strict,partial,next)
        if(a instanceof Map || b instanceof Map || a instanceof Set || b instanceof Set){
            if(a.constructor!==b.constructor || a.size!==b.size)return false
            const rest=Array.from(a)
            for(const item of b){
                const index=rest.findIndex(value=>equal(value,item))
                if(index<0)return false
                rest.splice(index,1)
            }
            return true
        }
        const keys=obj=>[...Object.keys(obj),...Object.getOwnPropertySymbols(obj)].filter(k=>Object.prototype.propertyIsEnumerable.call(obj,k) &&
            (strict || partial || obj[k]!==undefined))
        const expected=keys(b)
        if(!partial && keys(a).length!==expected.length)return false
        return expected.every(key=>(partial?key in a:own(a,key))&&equal(a[key],b[key]))
    }
    function asymmetricMatchers(invert){
        const check=predicate=>new Asymmetric(value=>Boolean(predicate(value))!==invert)
        return {
            any:type=>check(value=>instance(value,type)),
            anything:()=>check(value=>value!=null),
            closeTo:(value,digits)=>check(n=>near(n,value,digits)),
            stringContaining:part=>check(text=>typeof text==="string"&&text.includes(part)),
            stringMatching:re=>check(text=>pattern(text,new RegExp(re))),
            arrayContaining:items=>check(arr=>Array.isArray(arr)&&items.every(item=>arr.some(x=>same(x,item)))),
            arrayOf:item=>check(arr=>Array.isArray(arr)&&arr.every(x=>same(x,item))),
            objectContaining:props=>check(obj=>obj!=null&&typeof obj==="object"&&
                Object.keys(props).every(key=>key in obj&&same(obj[key],props[key])))
        }
    }
    function pathMatch(object,key,want) {
        const parts=Array.isArray(key)?key:String(key).replace(/\[(\d+)\]/g,".$1").replace(/^\./,"").split(".")
        if(!parts.length)return false
        for(const part of parts) {
            if(object==null || !(part in Object(object)))return false
            object=object[part]
        }
        return !want.length || same(object,want[0])
    }
    function errorMatch(error,expected){
        if(expected===undefined)return true
        const message=String(error?.message??error)
        if(typeof expected==="function")return error instanceof expected
        if(expected instanceof RegExp)return pattern(message,expected)
        if(typeof expected==="string")return message.includes(expected)
        if(expected instanceof Error)return message===expected.message
        return same(error,expected)
    }
    function capture(error) {
        // Inside a test, soft failures are observable immediately by
        // the body and its teardown. Standalone scripts have no TestInfo.
        if(test){test._record(error);return}
        if(failures.length<16)failures.push(String(error?.message??error).slice(0,256))
    }
    function finish(consume=false) {
        if(failures.length){
            const message=failures.join("\n")
            // The test runner reports each case separately. Ordinary
            // scripts retain their failures until the invocation ends.
            if(consume)failures.length=0
            throw new Error("Soft assertions failed: "+message)
        }
    }
    // The user callback may stay pending without producing a value.
    // Bound just that attempt. Sleeping until the last probe must still
    // leave a chance for an immediately available result at the deadline.
    async function bounded(probe,end,signal,onTimeout){
        const timer=end===Infinity?undefined:delay()
        let closed=false,abort,wait
        const alarm=async()=>{
            do{
                await timer.wait(Math.min(300000,Math.max(1,end-Date.now())))
                if(closed)return
            }while(Date.now()<end)
            throw onTimeout()
        }
        try{
            const pending=[]
            if(timer){wait=alarm();pending.push(wait)}
            if(signal)pending.push(new Promise((_,reject)=>{
                abort=()=>reject(signal.reason??new Error("Assertion aborted"))
                signal.addEventListener("abort",abort)
            }))
            return await (pending.length?Promise.race([probe(),...pending]):probe())
        }finally{
            closed=true
            if(abort)signal.removeEventListener("abort",abort)
            if(timer){
                timer.cancel()
                // A workflow checks its outstanding operations on return.
                await wait.catch(()=>{})
            }
        }
    }
    async function callbackRetry(name,probe,options,defaultTimeout){
        const {timeout=defaultTimeout,signal}=options
        const end=timeout===0?Infinity:Date.now()+timeout
        let previous
        const expired=()=>{
            const reason="Timeout "+timeout+"ms exceeded in expect."+name
            const error=new Error(previous?.message?previous.message+"\n"+reason:reason)
            error.matcherResult={...previous?.matcherResult,name:previous?.matcherResult?.name??name,
                message:error.message,timedOut:true}
            return error
        }
        return retry(async()=>{
            previous=await bounded(probe,end,signal,expired)
            return previous
        },options,defaultTimeout)
    }
    // A successful user action is never replayed by a locator assertion.
    async function retry(probe,options,defaultTimeout) {
        const {intervals=[100,250,500,1000],timeout=defaultTimeout,signal}=options
        if(!Array.isArray(intervals)||!intervals.length||intervals.some(ms=>!Number.isFinite(ms)||ms<0||ms>300000))
            throw new TypeError("Expected polling intervals in milliseconds")
        if(!Number.isFinite(timeout)||timeout<0)throw new TypeError("Expected a non-negative timeout")
        const end=timeout===0?Infinity:Date.now()+timeout
        let step=0
        for(;;){
            if(signal?.aborted)throw signal.reason??new Error("Assertion aborted")
            const error=await probe(Math.min(300000,Math.max(1,end-Date.now())))
            if(!error)return
            const ms=intervals[Math.min(step++,intervals.length-1)]
            const left=end-Date.now()
            if(left<=0)throw error
            // A long next interval must not discard the remaining budget.
            // Give a short assertion one last observation at its deadline.
            if(signal){
                if(signal.aborted)throw signal.reason??new Error("Assertion aborted")
                const timer=delay()
                signal.addEventListener("abort",timer.cancel)
                try{await timer.wait(Math.min(ms,left))}
                finally{signal.removeEventListener("abort",timer.cancel)}
            }else await delay(Math.min(ms,left))
        }
    }
    // Only an explicit matcher request formats values. Traverse data
    // properties without calling toJSON or accessors, bound the work on
    // wide/deep values and keep repeated references distinct from cycles.
    function stringify(value,maxDepth=10,maxWidth=10) {
        const depth=Math.min(32,Math.max(0,maxDepth)),width=Math.min(1000,Math.max(0,maxWidth))
        const path=[]
        let budget=10000
        const take=text=>{
            const out=text.length<=budget?text:text.slice(0,budget)+"…"
            budget=Math.max(0,budget-out.length)
            return out
        }
        function visit(v,level) {
            if(typeof v==="string")return take(JSON.stringify(v.slice(0,budget+1)))
            if(typeof v==="function")return take("[Function "+(v.name||"anonymous")+"]")
            if(typeof v==="bigint")return take(String(v)+"n")
            if(Object.is(v,-0))return take("-0")
            if(!v || typeof v!=="object" || v instanceof RegExp || v instanceof Error)return take(String(v))
            if(v instanceof Date)return take(Number.isNaN(v.getTime())?"Date { NaN }":v.toISOString())
            if(path.includes(v))return take("[Circular]")
            const array=Array.isArray(v), map=v instanceof Map, set=v instanceof Set
            if(level>=depth)return take(array?"[Array]":map?"[Map]":set?"[Set]":"[Object]")
            path.push(v)
            const parts=[]
            const full=()=>parts.length>=width || !budget
            const add=item=>{parts.push(item);budget=Math.max(0,budget-2)}
            if(array){
                for(let i=0;i<v.length;i++){
                    if(full()){parts.push("…");break}
                    const property=Object.getOwnPropertyDescriptor(v,String(i))
                    add(!property?"":property.get?"[Getter]":visit(property.value,level+1))
                }
            }else if(map || set){
                for(const item of v){
                    if(full()){parts.push("…");break}
                    add(map?visit(item[0],level+1)+" => "+visit(item[1],level+1):visit(item,level+1))
                }
            }else{
                for(const key of Object.keys(v)){
                    if(full()){parts.push("…");break}
                    const property=Object.getOwnPropertyDescriptor(v,key)
                    add(take(JSON.stringify(key)+": ")+(property.get?"[Getter]":visit(property.value,level+1)))
                }
            }
            path.pop()
            const body=parts.join(", ")
            return array?"["+body+"]":(map?"Map ":set?"Set ":"")+"{"+body+"}"
        }
        return visit(value,0)
    }
    function matcherHint(name,received="received",expected="expected",options={}){
        const color=(fn,text)=>fn?fn(String(text)):String(text)
        let hint="expect"
        if(!options.isDirectExpectCall && received!=="")hint+="("+color(options.receivedColor,received)+")"
        if(options.promise)hint+="."+options.promise
        if(options.isNot)hint+=".not"
        const args=expected===""?[]:[color(options.expectedColor,expected)]
        if(options.secondArgument)args.push(color(options.secondArgumentColor,options.secondArgument))
        return hint+(name.startsWith(".")?"":".")+name+"("+args.join(", ")+")"+(options.comment?" // "+options.comment:"")
    }
    function printWithType(name,value,print){
        const kind=value===null?"null":Array.isArray(value)?"array":value instanceof Date?"date":
            value instanceof RegExp?"regexp":value instanceof Map?"map":value instanceof Set?"set":typeof value
        return (value==null?"":name+" has type:  "+kind+"\n")+name+" has value: "+print(value)
    }
    // Trim the shared edges of long multiline values in compact mode.
    // This keeps diagnostics linear even for large text snapshots.
    function printDiffOrStringify(expected,received,left="Expected",right="Received",expand=false){
        if(typeof expected==="string" && typeof received==="string" &&
            (expected.includes("\n") || received.includes("\n")) && expected!==received){
            const a=expected.slice(0,10000).split("\n"),b=received.slice(0,10000).split("\n")
            let start=0,end=0
            while(start<a.length && start<b.length && a[start]===b[start])start++
            while(end<a.length-start && end<b.length-start && a[a.length-1-end]===b[b.length-1-end])end++
            const lines=["- "+left,"+ "+right,""]
            if(!expand && start>3)lines.push("…")
            for(let i=expand?0:Math.max(0,start-3);i<start;i++)lines.push("  "+a[i])
            for(let i=start;i<a.length-end;i++)lines.push("- "+a[i])
            for(let i=start;i<b.length-end;i++)lines.push("+ "+b[i])
            for(let i=end;i>(expand?0:Math.max(0,end-3));i--)lines.push("  "+a[a.length-i])
            if((!expand && end>3)||expected.length>10000||received.length>10000)lines.push("…")
            return lines.join("\n")
        }
        const width=Math.max(left.length,right.length)
        return left+": "+" ".repeat(width-left.length)+stringify(expected)+"\n"+
            right+": "+" ".repeat(width-right.length)+stringify(received)
    }
    function matcherUtils(){
        return {matcherHint,stringify,printExpected:value=>stringify(value),printReceived:value=>stringify(value),
            printWithType,printDiffOrStringify,diff:(a,b)=>same(a,b)?null:printDiffOrStringify(a,b)}
    }
    // Async browser matchers are available after promise unwrapping,
    // but must not be nested inside generic polling assertions.
    const asyncNames=new Set(("toBeAttached toBeChecked toBeDisabled toBeEditable toBeEmpty toBeEnabled toBeFocused toBeHidden " +
        "toBeInViewport toBeVisible toContainClass toContainText toHaveAccessibleDescription " +
        "toHaveAccessibleErrorMessage toHaveAccessibleName toHaveAttribute toHaveClass toHaveCount " +
        "toHaveCSS toHaveId toHaveJSProperty toHaveRole toHaveScreenshot toHaveText toHaveValue " +
        "toHaveValues toMatchAriaSnapshot toHaveTitle toHaveURL toBeOK toPass").split(" "))
    function create(defaults,custom){
        function checks(actual,options,negated,promise="",builtinsOnly=false) {
            const verify=(pass,name,detail,metadata)=>{
                if(Boolean(pass)!==negated)return
                const message=options.message?options.message+": ":""
                const text=detail?detail():"expect"+(negated?".not":"")+"."+name+" failed"
                const error=new Error(message+text)
                error.matcherResult={...metadata,name,pass:Boolean(pass),message:text}
                throw error
            }
            const throws=expected=>{
                if(promise==="rejects")return verify(errorMatch(actual,expected),"toThrow")
                if(typeof actual!=="function")throw new TypeError("toThrow expects a function")
                try{actual()}catch(error){return verify(errorMatch(error,expected),"toThrow")}
                verify(false,"toThrow")
            }
            const result={
                toBe:v=>verify(Object.is(actual,v),"toBe"),
                toEqual:v=>verify(same(actual,v),"toEqual"),
                toStrictEqual:v=>verify(same(actual,v,true),"toStrictEqual"),
                toBeInstanceOf:type=>verify(actual instanceof type,"toBeInstanceOf"),
                toMatch:v=>verify(v instanceof RegExp?pattern(actual,v):actual.includes(v),"toMatch"),
                toBeTruthy:()=>verify(actual,"toBeTruthy"),toBeFalsy:()=>verify(!actual,"toBeFalsy"),
                toBeNull:()=>verify(actual===null,"toBeNull"),toBeDefined:()=>verify(actual!==undefined,"toBeDefined"),
                toBeUndefined:()=>verify(actual===undefined,"toBeUndefined"),toBeNaN:()=>verify(Number.isNaN(actual),"toBeNaN"),
                toHaveLength:n=>verify(actual.length===n,"toHaveLength"),
                toContain:v=>verify(typeof actual==="string"?actual.includes(v):Array.from(actual).includes(v),"toContain"),
                toContainEqual:v=>verify(Array.from(actual).some(a=>same(a,v)),"toContainEqual"),
                toBeGreaterThan:n=>verify(actual>n,"toBeGreaterThan"),toBeGreaterThanOrEqual:n=>verify(actual>=n,"toBeGreaterThanOrEqual"),
                toBeLessThan:n=>verify(actual<n,"toBeLessThan"),toBeLessThanOrEqual:n=>verify(actual<=n,"toBeLessThanOrEqual"),
                toBeCloseTo:(n,d)=>verify(near(actual,n,d),"toBeCloseTo"),
                toHaveProperty:(key,...v)=>verify(pathMatch(actual,key,v),"toHaveProperty"),
                toMatchObject:v=>verify(same(actual,v,false,true),"toMatchObject"),
                toThrow:throws,toThrowError:throws,
                toBeOK:async()=>verify(await actual.ok(),"toBeOK"),
                toPass:(opts={})=>callbackRetry("toPass",async()=>{
                    try{await actual()}catch(error){return negated?null:error||new Error("toPass callback failed")}
                    return negated?new Error("expect.not.toPass failed"):null
                },{...options.toPass,...opts},0)
            }
            snapshots(actual,result,verify,negated,options,retry)
            if(!(actual instanceof Promise) && actual?._run){
                __chWebAssertions(actual,result,verify,negated,same,options,retry)
                if(actual._canExpect?.())__chChannelAssertions(actual,result,verify,negated,options)
            }
            if(builtinsOnly)return result
            for(const [name,matcher] of Object.entries(custom)){
                result[name]=(...args)=>{
                    const check=row=>{
                        if(typeof row?.pass!=="boolean"||typeof row.message!=="function")
                            throw new TypeError("A matcher must return pass and message()")
                        verify(row.pass,row.name||name,()=>row.message(),row)
                    }
                    const value=matcher.call({isNot:negated,promise,equals:same,timeout:options.timeout,
                        utils:matcherUtils()},actual,...args)
                    return value?.then?value.then(check):check(value)
                }
            }
            return result
        }
        function api(actual,options,negated=false,mode=""){
            const result=checks(mode?undefined:actual,options,negated)
            if(mode==="resolves" || mode==="rejects")for(const name of asyncNames)result[name]??=undefined
            for(const name of Object.keys(result)){
                let invoke=result[name]
                if(mode==="poll"){
                    invoke=(...args)=>callbackRetry("poll",async()=>{
                        if(typeof actual!=="function")throw new TypeError("expect.poll requires a function")
                        if(asyncNames.has(name))throw new Error("expect.poll does not support "+name)
                        const observed=await actual()
                        try{await checks(observed,options,negated)[name](...args)}
                        catch(error){return error??new Error("Polling matcher failed")}
                    },options,5000)
                }else if(mode){
                    invoke=async(...args)=>{
                        let rejected=false,value
                        const pending=typeof actual==="function"?actual():actual
                        if(typeof pending?.then!=="function")throw new TypeError("expect."+mode+" requires a Promise")
                        try{value=await pending}
                        catch(error){rejected=true;value=error}
                        if(rejected!==(mode==="rejects"))throw new Error("Unexpected promise outcome for expect."+mode)
                        await checks(value,options,negated,mode)[name](...args)
                    }
                }
                if(test){
                    const check=invoke
                    // Record the failure before soft assertions consume
                    // it. Retried probes stay within the same assertion.
                    invoke=(...args)=>{
                        const label=[mode,options.soft?"soft":"",negated?"not":"",name].filter(Boolean).join(" ")
                        const title=options.message || "Expect "+JSON.stringify(label)
                        return test._assert(title,()=>check(...args))
                    }
                }
                result[name]=options.soft?(...args)=>{
                    try{
                        const value=invoke(...args)
                        if(value?.then)return value.catch(capture)
                        return value
                    }catch(error){capture(error)}
                }:invoke
            }
            Object.defineProperty(result,"not",{get:()=>api(actual,options,!negated,mode)})
            if(!mode)for(const key of ["resolves","rejects"])
                Object.defineProperty(result,key,{get:()=>api(actual,options,negated,key)})
            return result
        }
        const settings=opts=>({timeout:5000,...test?.project.expect,...defaults,
            ...(typeof opts==="string"?{message:opts}:opts),_case:test})
        const expect=(actual,opts)=>api(actual,settings(opts))
        // Asymmetric matchers must complete synchronously inside deep
        // comparisons. Use the same negation, helpers and timeout as a
        // direct call, without recording a second soft failure.
        function expose(name,matcher){
            for(const inverse of [false,true]){
                const receiver=inverse?expect.not:expect
                receiver[name]=(...args)=>new Asymmetric(actual=>{
                    const row=matcher.call({isNot:inverse,promise:"",equals:same,
                        timeout:settings().timeout,utils:matcherUtils()},actual,...args)
                    if(row?.then)throw new TypeError("Asymmetric matchers must be synchronous")
                    if(typeof row?.pass!=="boolean")throw new TypeError("Expected a matcher result")
                    return row.pass!==inverse
                })
            }
        }
        Object.assign(expect,asymmetricMatchers(false),{
            not:asymmetricMatchers(true),
            poll:(fn,opts)=>api(fn,settings(opts),false,"poll"),
            configure:opts=>create({...defaults,...opts},{...custom}),
            extend(extra){
                const entries=Object.entries(extra)
                for(const [name,matcher] of entries){
                    if(typeof matcher!=="function")throw new TypeError("Expected a matcher function for "+name)
                    if(!name || (!own(custom,name) && (name in expect || name==="resolves" || name==="rejects")))
                        throw new TypeError("Reserved matcher name "+name)
                }
                // New names are visible even when the caller does not
                // save the returned function. Built-in overrides stay
                // local to the extended instance.
                const builtin=checks(undefined,settings(),false,"",true)
                for(const [name,matcher] of entries){
                    if(own(builtin,name)||asyncNames.has(name))continue
                    custom[name]=matcher
                    expose(name,matcher)
                }
                return create(defaults,{...custom,...extra})
            },
            getState:()=>test?{currentTestName:test.titlePath.join(" "),testPath:test.file}:{},
            _finish:finish,_matchers:custom,
            _test(info){
                test=info
                snapshots=__chSnapshots(host,delay)
            }
        })
        Object.defineProperty(expect,"soft",{enumerable:true,get:()=>
            defaults.soft?expect:create({...defaults,soft:true},{...custom})})
        for(const [name,matcher] of Object.entries(custom))expose(name,matcher)
        return expect
    }
    return create({},{})
}

// Standard browser conditions can wait at the endpoint. Keep arbitrary
// predicates, custom retry intervals and local overlay handlers in this
// interpreter. They may await other tools or affect the next observation.
function __chChannelAssertions(actual,result,verify,negated,settings){
    const states={
        toBeVisible:["visible","hidden"],toBeHidden:["hidden","visible"],
        toBeAttached:["attached","detached"],toBeEnabled:["enabled","disabled"],
        toBeDisabled:["disabled","enabled"],toBeEditable:["editable","readonly"],
        toBeFocused:["focused"],toBeEmpty:["empty"]
    }
    const reads={
        toHaveTitle:"title",toHaveURL:"url",toHaveValue:"value",toHaveValues:"values",
        toHaveAccessibleName:"accessible.name",toHaveAccessibleDescription:"accessible.description",
        toHaveAccessibleErrorMessage:"accessible.error.message",toHaveRole:"role",toHaveId:"id",
        toHaveText:"text",toContainText:"text",toHaveClass:"class",toContainClass:"class"
    }
    const terms=(input,opts,normalizeWhiteSpace=false,matchSubstring=false)=>
        (Array.isArray(input)?input:[input]).map(entry=>{
            const text={normalizeWhiteSpace,matchSubstring,ignoreCase:opts.ignoreCase}
            if(entry instanceof RegExp)return {...text,regexSource:entry.source,regexFlags:entry.flags}
            if(typeof entry!=="string")throw new TypeError("Expected a string or regular expression")
            return {...text,string:entry}
        })
    const install=(name,make)=>{
        const local=result[name]
        result[name]=async(...args)=>{
            if(!actual._canExpect())return local(...args)
            const query=make(...args)
            if(!query || query[1]?.intervals)return local(...args)
            const [expression,opts={},data={}]=query
            const timeout=opts.timeout??settings.timeout
            if(!Number.isFinite(timeout)||timeout<0)throw new TypeError("Expected a non-negative timeout")
            const row=await actual._wireExpect({expression,...data,isNot:negated,timeout,signal:opts.signal,_expect:true})
            if(!row)return local(...args)
            if(row.passed)return
            const details=row.message??("expect"+(negated?".not":"")+"."+name+" failed"+
                (row.timedOut?" after "+timeout+"ms":""))
            try{verify(negated,name,()=>details)}
            catch(error){
                Object.assign(error.matcherResult,{actual:row.received,ariaSnapshot:row.ariaSnapshot,
                    timedOut:row.timedOut,log:row.log})
                throw error
            }
        }
    }
    for(const [name,[on,off]] of Object.entries(states)){
        install(name,(opts={})=>{
            if(opts[on]===false && !off)return
            return ["to.be."+(opts[on]===false?off:on),opts]
        })
    }
    install("toBeChecked",(opts={})=>{
        if(opts.indeterminate && opts.checked!==undefined)throw new TypeError("Choose checked or indeterminate")
        return ["to.be.checked",opts,{expectedValue:{checked:opts.checked,indeterminate:opts.indeterminate}}]
    })
    install("toBeInViewport",(opts={})=>{
        const ratio=opts.ratio??0
        if(!Number.isFinite(ratio)||ratio<0||ratio>1)throw new TypeError("Expected ratio from 0 to 1")
        return ["to.be.in.viewport",opts,{expectedNumber:ratio}]
    })
    install("toHaveCount",(expectedNumber,opts)=>["to.have.count",opts,{expectedNumber}])
    install("toHaveAttribute",(expressionArg,value,opts={})=>{
        if(value!==null && typeof value==="object" && !(value instanceof RegExp)){
            opts=value
            value=undefined
        }
        if(value===undefined)return ["to.have.attribute",opts,{expressionArg}]
        return ["to.have.attribute.value",opts,{expressionArg,expectedText:terms(value,opts)}]
    })
    install("toHaveCSS",(expressionArg,value,opts={})=>
        ["to.have.css",opts,{expressionArg,pseudo:opts.pseudo?.replace(/^::?/,""),expectedText:terms(value,opts)}])
    install("toHaveJSProperty",(expressionArg,expectedValue,opts)=>
        ["to.have.property",opts,{expressionArg,expectedValue}])
    for(const [name,property] of Object.entries(reads)){
        install(name,(input,opts={})=>{
            if(property==="url"){
                if(typeof input==="function" || input instanceof URLPattern)return
                const base=actual._baseURL()
                if(typeof input==="string" && base)input=new URL(input,base).href
            }
            const array=Array.isArray(input) && property!=="values"
            const contain=name==="toContainClass" || name==="toContainText" && array
            const expression=(contain?"to.contain.":"to.have.")+property+(array?".array":"")
            const normalized=property==="text"||property==="title"||property.startsWith("accessible.")
            return [expression,opts,{expectedText:terms(input,opts,normalized,name==="toContainText"),useInnerText:opts.useInnerText}]
        })
    }
}

// String text assertions collapse layout whitespace. Regular expressions
// inspect the original text and must not retain a global lastIndex across
// polls. Attribute and value assertions preserve whitespace.
function __chWebAssertions(actual,result,verify,negated,same,options,retryProbe) {
    const normalize=s=>s.replace(/[\u200b\u00ad]/g,"").replace(/\s+/g," ").trim()
    function match(value,expected,opts={},text=false,contains=false){
        if(typeof value!=="string")return false
        if(expected instanceof RegExp){
            let flags=expected.flags
            if(opts.ignoreCase!==undefined)flags=flags.replace("i","")+(opts.ignoreCase?"i":"")
            return new RegExp(expected.source,flags).test(value)
        }
        if(typeof expected!=="string")return false
        if(text){value=normalize(value);expected=normalize(expected)}
        if(opts.ignoreCase){value=value.toLowerCase();expected=expected.toLowerCase()}
        return contains?value.includes(expected):value===expected
    }
    const retry=(name,opts,test)=>retryProbe(async timeout=>{
        const pass=await test(timeout)
        try{verify(pass,name)}catch(error){return error}
    },{intervals:[50,100,250],...opts},options.timeout).catch(async error=>{
        // Channel assertions already carry the receiver snapshot. For
        // a native assertion, capture it only after the last failed probe.
        // Losing the node or timing out must preserve the original error.
        if(options._case && error?.matcherResult && actual.ariaSnapshot){
            try{
                const text=await actual.ariaSnapshot({timeout:200,_expect:true})
                if(text)error.matcherResult.ariaSnapshot=text.slice(0,8192)
            }catch{}
        }
        throw error
    })
    // A missing element satisfies hidden and detached, but neither
    // toHaveText nor its negation. A missing attribute on an existing
    // element is a distinct observation.
    function observe(name,property,opts,check,fields={},missing=negated){
        return retry(name,opts,async timeout=>{
            const row=await actual._run("assertion-value",{property,timeout,...fields})
            return row.missing?missing:check(row.value)
        })
    }
    const states={toBeVisible:"visible",toBeHidden:"hidden",toBeEnabled:"enabled",
        toBeDisabled:"disabled",toBeEditable:"editable",toBeAttached:"attached",
        toBeFocused:"focused",toBeEmpty:"empty"}
    for(const [name,property] of Object.entries(states)){
        result[name]=(opts={})=>{
            const expected=opts[property]??true
            const missing=property==="hidden"?true:["attached","visible"].includes(property)?!expected:negated
            return observe(name,property,opts,value=>value===expected,{},missing)
        }
    }
    result.toBeChecked=async (opts={})=>{
        if(opts.indeterminate && opts.checked!==undefined)throw new TypeError("Choose checked or indeterminate")
        const expected=opts.indeterminate?"mixed":opts.checked??true
        return observe("toBeChecked","check-state",opts,value=>value===expected)
    }
    result.toBeInViewport=async (opts={})=>{
        const ratio=opts.ratio??0
        if(!Number.isFinite(ratio)||ratio<0||ratio>1)throw new TypeError("Expected ratio from 0 to 1")
        return observe("toBeInViewport","intersection",opts,value=>value>0 && value+1e-9>=ratio,{},false)
    }
    result.toHaveCount=(wanted,opts)=>retry("toHaveCount",opts,async timeout=>
        await actual._run("count",{timeout,_expect:true})===wanted)
    result.toHaveTitle=(expected,opts)=>retry("toHaveTitle",opts,async timeout=>
        match(await actual._run("title",{timeout,_expect:true}),expected,opts,true))
    result.toHaveURL=(expected,opts)=>retry("toHaveURL",opts,async timeout=>{
        const current=await actual._run("url",{timeout,_expect:true})
        if(expected instanceof URLPattern)return expected.test(current)
        if(typeof expected==="function")return expected(new URL(current))
        const base=actual._baseURL()
        const target=base && typeof expected==="string"?new URL(expected,base).href:expected
        return match(current,target,opts)
    })
    const reads={toHaveValue:"input-value",toHaveAccessibleName:"accessible-name",
        toHaveAccessibleDescription:"accessible-description",toHaveAccessibleErrorMessage:"accessible-error",
        toHaveRole:"role",toHaveId:"attribute"}
    for(const [name,property] of Object.entries(reads))
        result[name]=(expected,opts)=>observe(name,property,opts,
            value=>match(value,expected,opts,property.startsWith("accessible-")),name==="toHaveId"?{name:"id"}:{})
    result.toHaveAttribute=(name,expected,opts)=>{
        if(expected && typeof expected==="object" && !(expected instanceof RegExp)){
            opts=expected
            expected=undefined
        }
        return observe("toHaveAttribute","attribute",opts,value=>
            expected===undefined?value!==null:match(value,expected,opts),{name})
    }
    result.toHaveCSS=(name,expected,opts)=>observe("toHaveCSS","css",opts,
        value=>match(value,expected,opts),{name,pseudo:opts?.pseudo})
    result.toHaveJSProperty=(name,expected,opts)=>retry("toHaveJSProperty",opts,async timeout=>{
        // Expando properties live in the page's own world. Evaluate
        // against the whole match set so disappearance is observable.
        const rows=await actual.evaluateAll((items,keys)=>{
            if(items.length>1)throw new Error("strict mode violation: locator matched multiple elements")
            if(!items.length)return []
            let parent=items[0]
            const last=keys.pop()
            for(const key of keys){
                parent=parent[key]
                if(parent==null)return [false]
            }
            return [true,parent[last]]
        },name.split("."),{timeout,_expect:true})
        return rows.length?rows[0] && same(rows[1],expected):negated
    })
    result.toHaveValues=(expected,opts)=>observe("toHaveValues","values",opts,values=>
        values.length===expected.length && values.every((v,i)=>match(v,expected[i],opts)))
    for(const name of ["toHaveText","toContainText","toHaveClass","toContainClass"]){
        const text=name.endsWith("Text")
        const contain=name.startsWith("toContain")
        result[name]=(expected,opts={})=>{
            const list=Array.isArray(expected)
            const compare=(value,wanted)=>{
                if(!text && contain){
                    if(typeof wanted!=="string")throw new TypeError("Expected a space-separated class list")
                    const present=new Set(value.split(/\s+/))
                    return wanted.split(/\s+/).filter(Boolean).every(token=>present.has(token))
                }
                return match(value,wanted,opts,text,contain)
            }
            return observe(name,text?"text":"class",opts,values=>{
                if(!list)return compare(values,expected)
                if(name!=="toContainText")
                    return values.length===expected.length && values.every((v,i)=>compare(v,expected[i]))
                let i=0
                for(const value of values)if(i<expected.length && compare(value,expected[i]))i++
                return i===expected.length
            },{list,inner:!!opts.useInnerText})
        }
    }
}
