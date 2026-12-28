// One observation resolves the locator, enforces strictness and reads
// the result without yielding to page mutations. Polling and cancellation
// stay in Rust. The renderer handles DOM semantics and JS regular
// expressions, with all expected values supplied as data.
function observe(steps,p,refs,query,decode,encode){
    const op=p.expression
    const array=op.endsWith(".array")
    const nodes=query(steps,"nodes",{},...refs)
    const node=nodes[0]
    const expected=p.expectedText||[]
    const value=decode(p.arg||["undefined"],refs.slice(refs.length-(p.handles?.length||0)))
    const semantics=query([],"semantics",{})
    const {tidy}=semantics
    function snapshot(root,depth=40,boxes=false){
        return collectAria(root,{ai:false,depth,boxes,offset:[0,0]},semantics).tree
    }
    function result(matches,received){
        if(matches!==p.isNot)return {matches}
        const row={matches,received:encode(received)}
        // A missing or invisible target needs context from the document.
        // Lists already carry the entire set of observed values.
        if(!array && op!=="to.have.count" && op!=="to.match.aria"){
            const specific=node && p.frameVisible && semantics.visible(node) &&
                op!=="to.have.title" && op!=="to.have.url"
            try{
                row.tree=specific?snapshot(node,op==="to.have.text"?40:1):snapshot(document.body)
            }catch{}
        }
        return row
    }
    function text(actual,test,classes=false){
        if(typeof actual!=="string")return false
        if(test?.regexSource!==undefined){
            if(classes)throw Error("Partial class matching requires a string")
            let flags=test.regexFlags||""
            if(test.ignoreCase!==undefined)
                flags=flags.replace(/i/g,"")+(test.ignoreCase?"i":"")
            return new RegExp(test.regexSource,flags).test(actual)
        }
        if(typeof test?.string!=="string")throw Error("Expected a text or regular expression matcher")
        function normalize(s){
            if(test.normalizeWhiteSpace)s=tidy(s)
            return test.ignoreCase?s.toLocaleLowerCase():s
        }
        const want=normalize(test.string),have=normalize(actual)
        if(classes){
            const tokens=new Set(have.split(/\s+/))
            return want.split(/\s+/).every(t=>!t || tokens.has(t))
        }
        return test.matchSubstring?have.includes(want):have===want
    }
    function read(property,list=false){
        const row=query(null,"assertion-value",{property,list,name:p.expressionArg,
            inner:p.useInnerText,pseudo:p.pseudo?"::"+p.pseudo:undefined,timeout:p.timeout},nodes)
        return row.value
    }
    if(op==="to.have.count")return result(nodes.length===p.expectedNumber,nodes.length)
    if(array || (op==="to.have.values" && node)){
        const classes=op==="to.contain.class.array" || op==="to.have.class.array"
        const subset=op==="to.contain.text.array"
        if(array && !classes && !subset && op!=="to.have.text.array")throw Error("Unknown list assertion")
        const entries=array?read(classes?"class":"text",true):read("values")
        let next=0
        for(const entry of entries){
            if(next===expected.length)break
            if(text(entry,expected[next],op==="to.contain.class.array"))++next
            else if(!subset)return result(false,entries)
        }
        return result(next===expected.length && (subset || next===entries.length),entries)
    }
    if(nodes.length>1)throw Error("strict mode violation: locator matched "+nodes.length+" elements")
    if(!node){
        const row={missing:true}
        try{row.tree=snapshot(document.body)}catch{}
        return row
    }
    if(op==="to.match.aria"){
        const template=__chAriaTemplate(value)
        const tree=snapshot(node,40,template.boxes)
        const matches=template.test(tree)
        return matches!==p.isNot?{matches}:{matches,tree}
    }
    if(op==="to.have.property"){
        const keys=p.expressionArg.split(".")
        let current=node
        for(const key of keys){
            if(current==null || (typeof current!=="object" && typeof current!=="function"))return result(false,undefined)
            current=current[key]
        }
        // Compare the object graph in the page world, before the
        // channel converts dates, typed arrays and back references.
        const seen=new WeakMap()
        function equal(a,b){
            if(a===b || (Number.isNaN(a)&&Number.isNaN(b)))return true
            if(!a||!b||typeof a!=="object"||typeof b!=="object"||a.constructor!==b.constructor)return false
            if(a instanceof Date)return a.getTime()===b.getTime()
            if(a instanceof RegExp)return a.source===b.source && a.flags===b.flags
            if(a instanceof URL)return a.href===b.href
            if(a instanceof Node || a instanceof Window)return false
            if(Array.isArray(a) && a.length!==b.length)return false
            if(seen.has(a))return seen.get(a)===b
            seen.set(a,b)
            const keys=Object.keys(a)
            return keys.length===Object.keys(b).length && keys.every(k=>Object.hasOwn(b,k)&&equal(a[k],b[k]))
        }
        return result(equal(current,value),current)
    }
    if(op==="to.be.in.viewport"){
        return query(null,"assertion-value",{property:"intersection",timeout:p.timeout},nodes).then(({value:r})=>
            result(r>0 && r+1e-9>=(p.expectedNumber??0),"viewport ratio "+r))
    }
    if(op==="to.be.checked"){
        if(value?.indeterminate && value.checked!==undefined)throw Error("Choose checked or indeterminate")
        const state=read("check-state")
        const match=value?.indeterminate?state==="mixed":(state===true)===(value?.checked!==false)
        return result(match,state==="mixed"?"indeterminate":state?"checked":"unchecked")
    }
    const pairs={
        "to.be.visible":["visible","visible","hidden"],
        "to.be.hidden":["visible","visible","hidden",true],
        "to.be.disabled":["disabled","disabled","enabled"],
        "to.be.enabled":["disabled","disabled","enabled",true],
        "to.be.editable":["editable","editable","readOnly"],
        "to.be.readonly":["editable","editable","readOnly",true],
        "to.be.empty":["empty","empty","notEmpty"],
        "to.be.focused":["focused","focused","inactive"],
        "to.be.attached":["attached","attached","detached"],
        "to.be.detached":["attached","attached","detached",true],
        "to.have.attribute":["attribute","attribute present","attribute not present"]
    }
    if(Object.hasOwn(pairs,op)){
        const [key,yes,no,invert]=pairs[op]
        const state=read(key)
        const pass=key==="attribute"?state!==null:key==="visible"?p.frameVisible&&state:state
        return result(invert?!pass:pass,pass?yes:no)
    }
    const fields={
        "to.have.accessible.name":"accessible-name","to.have.accessible.description":"accessible-description",
        "to.have.accessible.error.message":"accessible-error","to.have.attribute.value":"attribute",
        "to.have.role":"role","to.have.class":"class","to.contain.class":"class",
        "to.have.css":"css","to.have.text":"text","to.have.value":"input-value"
    }
    let actual
    if(op==="to.have.title")actual=document.title
    else if(op==="to.have.url")actual=location.href
    else if(op==="to.have.id")actual=node.id
    else if(Object.hasOwn(fields,op)){
        if(op==="to.have.value" && !["input","textarea","select"].includes((node.control||node).localName))
            throw Error("Expected an input, textarea or select")
        actual=read(fields[op])
    }else throw Error("Unknown assertion expression")
    return result(text(actual,expected[0],op==="to.contain.class"),actual)
}
