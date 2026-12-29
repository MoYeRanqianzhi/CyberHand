// Compile the ARIA list dialect into a predicate shared by the local
// interpreter and the browser channel's renderer-side assertions.
// YAML and the Playwright channel's JSON tree share one representation.
// Only data crosses the protocol, never executable template expressions.
function __chAriaTemplate(source,mode="contain"){
    const structured=source && typeof source==="object"
    if(!structured && typeof source!=="string")throw new TypeError("Expected an ARIA snapshot template")
    const root={children:[],mode}
    const parents=[{indent:-1,item:root}]
    const modes=["contain","equal","deep-equal"]
    const normalize=text=>text.replace(/[\u200b\u00ad]/g,"").replace(/\s+/g," ").trim()
    let boxes=false,ai=false,line=0
    function invalid(reason){throw new Error("ARIA template line "+line+": "+reason)}
    function scalar(raw){
        if(raw.startsWith('"')){
            try{return normalize(JSON.parse(raw))}catch(e){invalid("invalid quoted string")}
        }
        if(raw.startsWith("'") && raw.endsWith("'"))return normalize(raw.slice(1,-1).replace(/''/g,"'"))
        if(raw.length>1 && raw.startsWith("/") && raw.endsWith("/")){
            try{return {re:new RegExp(raw.slice(1,-1)),literal:raw}}catch(e){}
        }
        return normalize(raw)
    }
    function nameLength(s){
        const delimiter=s[0]
        let inClass=false
        for(let i=1;i<s.length;i++){
            if(s[i]==="\\"){i++;continue}
            if(delimiter==="/"){
                if(s[i]==="[")inClass=true
                if(s[i]==="]")inClass=false
            }
            if(!inClass && s[i]===delimiter)return i+1
        }
        invalid("unterminated name")
    }
    function state(key,value){
        if(key==="level" && /^\d+$/.test(value))return Number(value)
        if(key==="box" && /^-?\d+(,-?\d+){3}$/.test(value)){boxes=true;return value}
        if(key==="ref" || key==="cursor"){ai=true;return value}
        if(key==="invalid" && ["grammar","spelling"].includes(value))return value
        if(["pressed","checked"].includes(key) && value==="mixed")return value
        if(key==="ariaHidden")ai=true
        if(!["checked","disabled","expanded","active","invalid","pressed","required","selected","ariaHidden"].includes(key))
            invalid("unknown attribute or invalid value for "+key)
        if(value!=="true" && value!=="false")invalid("expected a boolean for "+key)
        return value==="true"
    }
    // A channel template represents plain text with both a literal
    // and a normalized form. A role name has a separate regex type.
    function textValue(value){
        if(typeof value?.raw!=="string")invalid("invalid text value")
        if(!value.literal && value.raw.startsWith("/") && value.raw.endsWith("/") && value.raw.length>1)
            return scalar(value.raw)
        return normalize(value.raw)
    }
    function decode(data,depth){
        if(depth>48)invalid("template is too deep")
        if(data?.kind==="text")return {role:"text",text:textValue(data.text),children:[],props:{},states:{}}
        if(data?.kind!=="role" || typeof data.role!=="string")invalid("expected a role or text node")
        const item={role:data.role,states:{},props:{},children:[]}
        if(typeof data.name==="string")item.name=normalize(data.name)
        else if(typeof data.name?.pattern==="string")item.name={re:new RegExp(data.name.pattern)}
        else if(data.name!==undefined)invalid("invalid role name")
        for(const k of ["checked","disabled","expanded","active","invalid","level","pressed","required","selected"]){
            if(data[k]!==undefined)item.states[k]=state(k,String(data[k]))
        }
        for(const k of ["url","placeholder"]){
            if(data.props?.[k]!==undefined)item.props[k]=textValue(data.props[k])
        }
        if(data.containerMode!==undefined){
            if(!modes.includes(data.containerMode))invalid("unknown children mode")
            item.mode=data.containerMode
        }
        if(data.children!==undefined){
            if(!Array.isArray(data.children))invalid("expected a children list")
            item.children=data.children.map(child=>decode(child,depth+1))
        }
        return item
    }
    if(structured)root.children.push(decode(source,0))
    for(const original of structured?[]:source.split(/\r?\n/)){
        ++line
        const raw=original.trim()
        if(!raw || raw.startsWith("#"))continue
        if(!raw.startsWith("- "))invalid("expected a list item")
        const indent=original.length-original.trimStart().length
        while(parents.at(-1).indent>=indent)parents.pop()
        if(parents.length>48)invalid("template is too deep")
        const parent=parents.at(-1).item
        if(parent.indent!==undefined && parent.indent!==indent)invalid("inconsistent indentation")
        parent.indent=indent
        let s=raw.slice(2).trim()
        if(s.startsWith("/")){
            const prop=/^\/([a-zA-Z]+):\s*(.*)$/.exec(s)
            if(!prop)invalid("expected a property and value")
            const key=prop[1],value=prop[2]
            if(key==="children"){
                if(!modes.includes(value))invalid("unknown children mode")
                parent.mode=value
            }else if(["url","placeholder","baseURI"].includes(key) && parent!==root){
                parent.props[key]=scalar(value)
                if(key==="baseURI")ai=true
            }else invalid("Unknown property /"+key)
            continue
        }
        // A YAML key containing colon-space or a comment marker can be
        // quoted separately from the JSON string for its accessible name.
        if(s[0]==="'"){
            const key=/^'((?:[^']|'')*)'(\s*:.*)?$/.exec(s)
            if(!key)invalid("invalid quoted key")
            s=key[1].replace(/''/g,"'")+(key[2]||"")
        }
        const kind=/^[a-zA-Z][\w-]*/.exec(s)
        if(!kind)invalid("expected a role")
        const item={role:kind[0],states:{},props:{},children:[]}
        s=s.slice(kind[0].length).trim()
        if(s.startsWith('"') || s.startsWith("/")){
            const n=nameLength(s)
            item.name=scalar(s.slice(0,n))
            s=s.slice(n).trim()
        }
        while(s.startsWith("[")){
            const token=/^\[([a-zA-Z-]+)(?:=([^\]]+))?\]/.exec(s)
            if(!token)invalid("invalid state")
            const key=token[1]==="aria-hidden"?"ariaHidden":token[1]
            item.states[key]=state(key,token[2]??"true")
            s=s.slice(token[0].length).trim()
        }
        if(s && !s.startsWith(":"))invalid("unexpected characters after role")
        const rest=s.slice(1).trim()
        if(rest)item.text=scalar(rest)
        parent.children.push(item)
        if(s===":")parents.push({indent,item})
    }
    if(!root.children.length && !source.includes("/children:"))invalid("empty template")
    function matches(actual,expected){
        if(expected===undefined)return true
        if(actual==null)return false
        const value=normalize(actual)
        return typeof expected==="string"?value===expected:value===expected.literal||expected.re.test(value)
    }
    function node(row,item,inherited){
        if(typeof row==="string")row={role:"text",text:row}
        if(item.role==="fragment"?row.role==="text":row.role!==item.role)return false
        if(!matches(row.name??"",item.name) || !matches(row.text,item.text))return false
        for(const [key,value] of Object.entries(item.states)){
            if(key==="box"){
                if(!row.box || ["x","y","width","height"].map(k=>Math.round(row.box[k])).join(",")!==value)return false
            }else if((row[key]??false)!==value)return false
        }
        for(const [key,value] of Object.entries(item.props))if(!matches(row[key],value))return false
        const children=row.children??(row.text!==undefined && item.text===undefined && row.role!=="text"?[row.text]:[])
        return list(children,item.children,item.mode??inherited)
    }
    function list(actual,expected,kind){
        if(kind!=="contain" && actual.length!==expected.length)return false
        let index=0
        for(const row of actual){
            if(index===expected.length)break
            if(node(row,expected[index],kind==="deep-equal"?kind:"contain"))index++
            else if(kind!=="contain")return false
        }
        return index===expected.length
    }
    function test(rows){
        // A partial template can start at any descendant. An explicit
        // exact root applies to the selected scope, never a smaller one.
        const pending=[rows]
        while(pending.length){
            const current=pending.pop()
            if(list(current,root.children,root.mode))return true
            if(root.mode!=="contain")return false
            for(const row of current){
                if(row.children)pending.push(row.children)
                else if(row.text && row.role!=="text")pending.push([row.text])
            }
        }
        return false
    }
    // Highlight the actual matching nodes, without highlighting every
    // ancestor whose descendants would satisfy a containment assertion.
    function select(rows){
        const matches=[],pending=[rows]
        while(pending.length){
            const current=pending.pop()
            for(const row of current)if(row.children)pending.push(row.children)
            if(root.children.length===1 && root.mode==="contain"){
                for(const row of current)if(node(row,root.children[0],"contain"))matches.push(row)
            }else if(list(current,root.children,root.mode)){
                let index=0
                for(const row of current){
                    if(index===root.children.length)break
                    if(node(row,root.children[index],"contain")){matches.push(row);index++}
                }
            }
        }
        return matches
    }
    // The wire format carries a single role, text, or fragment root.
    // A fragment matches the container, not each matching child.
    function wire(){
        if(ai || boxes)throw new Error("Use a default ARIA snapshot without references or boxes")
        function value(text){
            const raw=typeof text==="string"?text:text.literal
            const result={raw,normalized:normalize(raw)}
            if(typeof text==="string" && raw.startsWith("/") && raw.endsWith("/"))result.literal=true
            return result
        }
        function encode(item){
            if(item.role==="text"){
                if(item.text===undefined)invalid("missing text value")
                return {kind:"text",text:value(item.text)}
            }
            const data={kind:"role",role:item.role,...item.states}
            if(item.name!==undefined)data.name=typeof item.name==="string"?item.name:{pattern:item.name.re.source}
            if(item.mode)data.containerMode=item.mode
            if(item.children.length)data.children=item.children.map(encode)
            if(item.text!==undefined)data.children=[{kind:"text",text:value(item.text)}]
            for(const [key,v] of Object.entries(item.props)){
                data.props??={}
                data.props[key]=value(v)
            }
            return data
        }
        if(root.children.length===1 && root.mode==="contain")return encode(root.children[0])
        return {kind:"role",role:"fragment",containerMode:root.mode,children:root.children.map(encode)}
    }
    function targets(rows,element,owners){
        const template=root.children[0], result=new Set()
        function visit(row,parent){
            const text=typeof row==="string" || row.role==="text"
            const owner=text?parent:owners.get(row)??parent
            if(node(row,template,"contain")){
                result.add(owner)
                return
            }
            if(text)return
            if(row.text!==undefined)visit(row.text,owner)
            for(const child of row.children||[])visit(child,owner)
        }
        visit({role:"fragment",children:rows},element)
        return Array.from(result)
    }
    return {test,select,wire,targets,boxes,mode:ai?"ai":"default"}
}
