// This opt-in helper lives in the inspected document. Keep all state
// local to this frame. A locator from a different frame must not become
// an instruction to a controller, or even a query in this document.
function (attribute, query, collect) {
  if (globalThis.playwright) return
  const paths = new WeakMap()
  const normalized = query([], "normalizer", {attribute})
  const semantics = query([], "semantics", {})
  const pattern = v => v instanceof RegExp ? {regex:v.source,flags:v.flags} : v
  const path = item => {
    if (!paths.has(item)) throw TypeError("Expected a locator from this frame")
    return paths.get(item)
  }
  const nodes = steps => query(steps,"nodes",{})
  const elementSteps = el => {
    if (!(el instanceof Element) || el.ownerDocument !== document) throw TypeError("Expected an element from this frame")
    return normalized(el)
  }
  // A separator inside a CSS attribute or a quoted role name is data.
  function parse(selector) {
    if (typeof selector !== "string" || !selector.trim()) throw TypeError("Expected a selector string")
    const steps = []
    let start=0, quote=""
    for(let i=0;i<=selector.length;i++) {
      const c=selector[i]
      if(c==="\\") { i++; continue }
      if(quote) { if(c===quote)quote=""; continue }
      if(c==="'" || c==='"') { quote=c; continue }
      if(i<selector.length && !selector.startsWith(">>",i))continue
      const part=selector.slice(start,i).trim()
      i++
      start=i+1
      const m=/^((?:internal:)?[\w-]+)=(.*)$/s.exec(part)
      const by=m?.[1].replace(/^internal:/,""), value=m?.[2]
      if(by==="nth" && /^-?\d+$/.test(value))steps.push({by,value:Number(value)})
      else if(by==="visible")steps.push({by:"filter",value:{visible:value==="true"}})
      else if(by==="aria-template")steps.push({by:"ariaTemplate",value:JSON.parse(value)})
      else if(by==="role"){
        const role=/^([\w-]+)(?:\[name=("(?:[^"\\]|\\.)*")([si]?)\])?$/.exec(value)
        if(!role)throw Error("Expected role or role with name")
        steps.push({by,value:role[1],options:role[2]?{name:JSON.parse(role[2]),exact:role[3]!=="i"}:{}})
      }else if(by==="text" || by==="label"){
        const literal=/^("(?:[^"\\]|\\.)*")([si]?)$/.exec(value)
        steps.push({by,value:literal?JSON.parse(literal[1]):value,options:{exact:!!literal&&literal[2]!=="i"}})
      }else if(by==="testid"||by==="attr"){
        const attr=/^\[([\w:.-]+)=("(?:[^"\\]|\\.)*")([si]?)\]$/.exec(value)
        if(!attr)throw Error("Expected an attribute selector")
        const type=by==="testid"?"testId":attr[1]==="alt"?"altText":attr[1]
        steps.push({by:type,value:JSON.parse(attr[2]),options:{attribute:attr[1],exact:attr[3]!=="i"}})
      }else if(["id","data-testid","data-test","data-test-id"].includes(by)){
        steps.push({by:"testId",value,options:{attribute:by}})
      }else if(by==="css" || by==="xpath")steps.push({by,value})
      else steps.push({by:/^(\/\/|\.\.)/.test(part)?"xpath":"css",value:part})
    }
    if(quote || !steps.length)throw Error("Invalid selector")
    return steps
  }
  function selector(el) {
    return elementSteps(el).map(({by,value,options:o={}})=>{
      const suffix=o.exact?"s":"i"
      if(by==="css")return value
      if(by==="nth")return "nth="+value
      if(by==="role")return "internal:role="+value+(o.name===undefined?"":"[name="+JSON.stringify(o.name)+suffix+"]")
      if(by==="testId"){
        const key=attribute.split(",").map(a=>a.trim()).find(a=>el.getAttribute(a)===value)||attribute.split(",")[0]
        return "internal:testid=["+key+"="+JSON.stringify(value)+"s]"
      }
      if(by==="label" || by==="text")return "internal:"+by+"="+JSON.stringify(value)+suffix
      return "internal:attr=["+(by==="altText"?"alt":by)+"="+JSON.stringify(value)+suffix+"]"
    }).join(" >> ")
  }
  // Render a locator for copying only. The expression is never evaluated.
  function generateLocator(el,language="javascript") {
    const python=language==="python",java=language==="java",cs=language==="csharp"
    const literal=v=>{
      const s=JSON.stringify(v)
      return python || java || cs ? s : "'"+s.slice(1,-1).replace(/\\"/g,'"').replace(/'/g,"\\'")+"'"
    }
    return elementSteps(el).map(({by,value,options:o={}})=>{
      let method=by==="css"?"locator":by==="nth"?"nth":"getBy"+by[0].toUpperCase()+by.slice(1)
      if(python)method=method.replace(/[A-Z]/g,c=>"_"+c.toLowerCase())
      if(cs)method=method[0].toUpperCase()+method.slice(1)
      let arg=by==="nth"?String(value):literal(value)
      if(by==="role" && (java || cs))arg="AriaRole."+(java?value.toUpperCase():value[0].toUpperCase()+value.slice(1))
      const fields=[]
      if(o.name!==undefined)fields.push(["name",literal(o.name)])
      if(o.exact)fields.push(["exact",python?"True":"true"])
      if(fields.length){
        if(python)arg+=", "+fields.map(([k,v])=>k+"="+v).join(", ")
        else if(java)arg+=", new Page."+method[0].toUpperCase()+method.slice(1)+"Options()"+fields.map(([k,v])=>".set"+k[0].toUpperCase()+k.slice(1)+"("+v+")").join("")
        else if(cs)arg+=", new() { "+fields.map(([k,v])=>k[0].toUpperCase()+k.slice(1)+" = "+v).join(", ")+" }"
        else arg+=", { "+fields.map(([k,v])=>k+": "+v).join(", ")+" }"
      }
      return method+"("+arg+")"
    }).join(".")
  }
  function filter(options) {
    const value={...options}
    for(const k of ["hasText","hasNotText"])if(k in value)value[k]=pattern(value[k])
    for(const k of ["has","hasNot"])if(k in value)value[k]=path(value[k])
    return {by:"filter",value}
  }
  function lookups(prefix) {
    const methods={locator:(selector,opts)=>locator([...prefix,...parse(selector),...(opts?[filter(opts)]:[])])}
    methods.getByAriaSnapshot=(source,opts={})=>locator([...prefix,{by:"ariaTemplate",value:__chAriaTemplate(source,opts.children).wire()}])
    for(const by of ["testId","altText","label","placeholder","text","title","role"]){
      methods["getBy"+by[0].toUpperCase()+by.slice(1)]=(value,opts={})=>{
        const options={...opts}
        if(by==="testId")options.attribute=attribute
        for(const k of ["name","description"])if(k in options)options[k]=pattern(options[k])
        return locator([...prefix,{by,value:pattern(value),options}])
      }
    }
    return methods
  }
  function locator(steps) {
    const append=step=>locator([...steps,step])
    const item={
      ...lookups(steps),
      get element(){return nodes(steps)[0]},
      get elements(){return nodes(steps)},
      filter:opts=>append(filter(opts)),visible:()=>append(filter({visible:true})),
      first:()=>append({by:"nth",value:0}),last:()=>append({by:"nth",value:-1}),
      nth:value=>append({by:"nth",value}),
      and:other=>append({by:"and",value:path(other)}),
      or:other=>append({by:"or",value:path(other)})
    }
    paths.set(item,steps)
    return item
  }
  function ariaSnapshot(root,options={}) {
    const {tree}=collect(root,{depth:options.depth??Infinity,boxes:!!options.boxes},semantics)
    const lines=[]
    const scalar=v=>/^[\w ]+$/.test(v)?v:JSON.stringify(v)
    function render(item,pad) {
      if(typeof item==="string"){lines.push(pad+"- text: "+scalar(item));return}
      let key=item.role+(item.name?" "+JSON.stringify(item.name):"")
      for(const k of ["checked","disabled","expanded","active","invalid","level","pressed","required","selected"])
        if(item[k])key+=" ["+k+(item[k]===true?"":"="+item[k])+"]"
      if(item.box)key+=" [box="+["x","y","width","height"].map(k=>Math.round(item.box[k])).join(",")+"]"
      if(/: | #/.test(key))key="'"+key.replace(/'/g,"''")+"'"
      const props=["url","baseURI","placeholder"].filter(k=>item[k]!==undefined)
      const nested=props.length || item.children?.length
      lines.push(pad+"- "+key+(nested?":":item.text?": "+scalar(item.text):""))
      for(const k of props)lines.push(pad+"  - /"+k+": "+scalar(item[k]))
      if(nested && item.text)render(item.text,pad+"  ")
      for(const child of item.children||[])render(child,pad+"  ")
    }
    for(const item of tree)render(item,"")
    return lines.join("\n")
  }
  const all=selector=>nodes(parse(selector))
  function one(selector,strict=false) {
    const list=all(selector)
    if(strict && list.length>1)throw Error("Strict selector matched "+list.length+" elements")
    return list[0]
  }
  globalThis.playwright={
    $:one,$$:all,inspect:selector=>globalThis.inspect?.(one(selector)),
    selector,generateLocator,ariaSnapshot,
    // An ordinary document cannot resume a paused host. A debugger
    // supplied by the embedding environment may expose its own hook.
    resume:()=>typeof globalThis.__pw_resume==="function"?globalThis.__pw_resume():false,
    ...lookups([])
  }
}
