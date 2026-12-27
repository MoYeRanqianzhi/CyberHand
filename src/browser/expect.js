// Each script or workflow owns its defaults, extensions and soft failures.
// Match failures name the assertion without printing page or request data.
function __chExpect(delay) {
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
        if(failures.length<16)failures.push(String(error?.message??error).slice(0,256))
    }
    function finish() {
        if(failures.length)throw new Error("Soft assertions failed: "+failures.join("\n"))
    }
    // Keep every probe inside the current interpreter. A successful
    // user action is never replayed by a locator assertion.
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
            if(Date.now()+ms>end)throw error
            await delay(ms)
        }
    }
    function create(defaults,custom){
        function checks(actual,options,negated,promise="") {
            const verify=(pass,name,detail)=>{
                if(Boolean(pass)!==negated)return
                const message=options.message?options.message+": ":""
                const text=detail?detail():"expect"+(negated?".not":"")+"."+name+" failed"
                const error=new Error(message+text)
                error.matcherResult={name,pass:Boolean(pass),message:text}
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
                toPass:(opts={})=>retry(async()=>{
                    try{await actual()}catch(error){return negated?null:error||new Error("toPass callback failed")}
                    return negated?new Error("expect.not.toPass failed"):null
                },{...options.toPass,...opts},0)
            }
            if(!(actual instanceof Promise) && actual?._run)__chWebAssertions(actual,result,verify,negated,same,options,retry)
            for(const [name,matcher] of Object.entries(custom)){
                result[name]=(...args)=>{
                    const check=row=>{
                        if(typeof row?.pass!=="boolean"||typeof row.message!=="function")
                            throw new TypeError("A matcher must return pass and message()")
                        verify(row.pass,name,()=>row.message())
                    }
                    const value=matcher.call({isNot:negated,promise,equals:same,timeout:options.timeout,
                        utils:{matcherHint:n=>"expect." + n,printExpected:String,printReceived:String}},actual,...args)
                    return value?.then?value.then(check):check(value)
                }
            }
            return result
        }
        function api(actual,options,negated=false,mode=""){
            const result=checks(mode?undefined:actual,options,negated)
            for(const name of Object.keys(result)){
                let invoke=result[name]
                if(mode==="poll"){
                    invoke=(...args)=>retry(async()=>{
                        const observed=await actual()
                        try{await checks(observed,options,negated)[name](...args)}
                        catch(error){if(!error.matcherResult)throw error;return error}
                    },options,5000)
                }else if(mode){
                    invoke=async(...args)=>{
                        let rejected=false,value
                        try{value=await (mode==="rejects"&&typeof actual==="function"?actual():actual)}
                        catch(error){rejected=true;value=error}
                        if(rejected!==(mode==="rejects"))throw new Error("Unexpected promise outcome for expect."+mode)
                        await checks(value,options,negated,mode)[name](...args)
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
        const settings=opts=>({...defaults,...(typeof opts==="string"?{message:opts}:opts)})
        const expect=(actual,opts)=>api(actual,settings(opts))
        return Object.assign(expect,asymmetricMatchers(false),{
            not:asymmetricMatchers(true),
            poll:(fn,opts)=>api(fn,settings(opts),false,"poll"),
            soft:(value,opts)=>api(value,{...settings(opts),soft:true}),
            configure:opts=>create(settings(opts),custom),
            extend:extra=>create(defaults,{...custom,...extra}),
            _finish:finish
        })
    }
    return create({timeout:5000},{})
}

function __chWebAssertions(actual,result,verify,negated,same,options,retryProbe) {
    const normalize = s => typeof s === "string" ? s.replace(/\s+/g," ").trim() : s
    function matches(a,b) { return b instanceof RegExp ? b.test(a) : normalize(a)===normalize(b) }
    async function retry(test,name,opts={}) {
        const timeout = opts.timeout ?? options.timeout
        const end = Date.now() + timeout
        for (;;) {
            const left=Math.max(1,end-Date.now())
            const ok=await test(left)
            if (Boolean(ok)!==negated) return
            if (Date.now()>=end) return verify(ok,name)
            await actual._run("wait-for-timeout",{ms:Math.min(75,left)})
        }
    }
    const states={toBeVisible:"visible",toBeHidden:"hidden",toBeEnabled:"enabled",toBeDisabled:"disabled",toBeEditable:"editable",
        toBeChecked:"checked",toBeAttached:"attached",toBeFocused:"focused"}
    for (const name of Object.keys(states)) {
        const action=states[name]
        result[name]=(opts={})=>retry(async timeout=>(await actual._run(action,{timeout}))===(opts[action]??true),name,opts)
    }
    const reads={toHaveCount:"count",toHaveValue:"input-value",toHaveTitle:"title",toHaveURL:"url",toHaveAccessibleName:"accessible-name",toHaveRole:"role"}
    for (const name of Object.keys(reads)) result[name]=(expected,opts)=>retry(async timeout=>matches(await actual._run(reads[name],{timeout}),expected),name,opts)
    for (const name of ["toHaveText","toContainText"]) {
        result[name]=(expected,opts={})=>retry(async timeout=>{
            const contain=name==="toContainText"
            const match=(value,want)=>contain && typeof want==="string"?normalize(value).includes(normalize(want)):matches(value,want)
            if (!Array.isArray(expected)) return match(await actual._run(opts.useInnerText?"inner-text":"text-content",{timeout}),expected)
            const texts=await actual._run("texts",{inner:!!opts.useInnerText,timeout})
            let i=0
            for (const text of texts) if (i<expected.length && match(text,expected[i])) ++i
            return i===expected.length && (contain||texts.length===i)
        },name,opts)
    }
    result.toHaveAttribute=(name,v,opts)=>retry(async timeout=>{
        const value=await actual._run("attribute",{name,timeout})
        return v===undefined ? value!==null : matches(value,v)
    },"toHaveAttribute",opts)
    result.toHaveClass=(v,opts)=>result.toHaveAttribute("class",v,opts)
    result.toHaveId=(v,opts)=>result.toHaveAttribute("id",v,opts)
    result.toHaveCSS=(name,v,opts)=>retry(async timeout=>matches(await actual._run("css",{name,timeout}),v),"toHaveCSS",opts)
    result.toHaveJSProperty=(name,v,opts)=>retry(async timeout=>same(await actual.evaluate((el,k)=>el[k],name,{timeout}),v),"toHaveJSProperty",opts)
    result.toBeEmpty=opts=>retry(async timeout=>!(await actual.evaluate(el=>el.value??el.textContent,null,{timeout})),"toBeEmpty",opts)
    result.toBeInViewport=(opts={})=>retry(async timeout=>await actual.evaluate((el,ratio)=>{
        const b=el.getBoundingClientRect()
        const area=Math.max(0,Math.min(innerWidth,b.right)-Math.max(0,b.left))*Math.max(0,Math.min(innerHeight,b.bottom)-Math.max(0,b.top))
        return area>0&&area>=b.width*b.height*ratio
    },opts.ratio||0,{timeout}),"toBeInViewport",opts)
}
