// Read the composed tree in a single browser task. This collector is
// isolated from the page for controller snapshots, even when the root
// came from a custom selector. Console queries operate locally and
// never publish node IDs to the controller.
function collectAria(root,opts,semantics) {
  const {role,label,tidy}=semantics
  const {ai,boxes,offset}=opts
  const ids=ai?registry():null
  const seen=new Set()
  let budget=2<<20
  const namedByContent=new Set(["button","link","heading","option","menuitem","menuitemcheckbox","menuitemradio",
    "checkbox","radio","switch","tab","treeitem","columnheader","rowheader","cell","gridcell","row","tooltip"])
  const fields=new Set(["textbox","searchbox","spinbutton","combobox","listbox","slider","tree","radiogroup","checkbox","radio","gridcell"])
  const unprinted=new Set(["none","presentation","generic"])
  const skip=new Set(["script","style","head","noscript","template","title","meta","link","br","wbr"])
  function excluded(node,style){
    return style.display==="none" || style.visibility==="hidden" || style.visibility==="collapse" ||
      style.contentVisibility==="hidden" || (!ai && node.getAttribute("aria-hidden")?.toLowerCase()==="true")
  }
  function text(value){
    const s=tidy(value)
    budget-=s.length
    if(budget<0)throw Error("ARIA snapshot exceeds 2 MiB. Narrow the locator")
    return s
  }
  function pseudo(node,where){
    const style=getComputedStyle(node,where)
    if(style.display==="none"||style.visibility!=="visible")return ""
    const content=style.content
    if(!content || !content.startsWith('"'))return ""
    const s=content.slice(1,-1).replace(/\\([0-9a-f]{1,6})\s?|\\(.)/gi,(_,hex,other)=>
        hex?String.fromCodePoint(Math.min(0x10ffff,parseInt(hex,16))):other)
    return style.display.startsWith("inline")?s:" "+s+" "
  }
  function children(node){
    if(node.localName==="details" && !node.open)return Array.from(node.children).filter(e=>e.localName==="summary").slice(0,1)
    const slotted=node.localName==="slot" && node.assignedNodes({flatten:true})
    const items=slotted?.length?slotted:(node.shadowRoot||node).childNodes
    const owned=node.getAttribute("aria-owns")
    if(!owned)return items
    return [...items,...owned.split(/\s+/).map(id=>node.getRootNode().getElementById(id)).filter(Boolean)]
  }
  function append(out,value){
    if(typeof value==="string" && typeof out.at(-1)==="string")out[out.length-1]+=value
    else if(value)out.push(value)
  }
  function flags(node,kind,item){
    const attr=k=>node.getAttribute("aria-"+k)?.toLowerCase()
    const bool=k=>attr(k)==="true"
    if(node.matches(":disabled") || bool("disabled"))item.disabled=true
    if(fields.has(kind) && (node.required || bool("required")))item.required=true
    if(kind==="heading")item.level=Number(attr("level")||node.localName[1])||2
    if(node.indeterminate || attr("checked")==="mixed")item.checked="mixed"
    else if(node.checked || bool("checked"))item.checked=true
    if(attr("pressed")==="mixed")item.pressed="mixed"
    else if(bool("pressed"))item.pressed=true
    if(node.selected || bool("selected"))item.selected=true
    if(bool("expanded"))item.expanded=true
    if(attr("invalid") && attr("invalid")!=="false")
      item.invalid=["grammar","spelling"].includes(attr("invalid"))?attr("invalid"):true
    if((ai || node!==document.body) && node.getRootNode().activeElement===node)item.active=true
    if(kind==="link" && node.hasAttribute("href"))item.url=text(node.getAttribute("href"))
    if(node.placeholder && tidy(node.placeholder)!==item.name)item.placeholder=text(node.placeholder)
    if(boxes){
      const r=node.getBoundingClientRect()
      item.box={x:r.x+offset[0],y:r.y+offset[1],width:r.width,height:r.height}
    }
  }
  function visit(node,out,nesting,pointer){
    if(seen.has(node))return
    if(nesting>256 || seen.size>=65536)throw Error("ARIA tree too large. Narrow the locator")
    seen.add(node)
    if(node.nodeType===3){append(out,node.data);return}
    if(node.nodeType!==1 || skip.has(node.localName))return
    const style=getComputedStyle(node)
    if(excluded(node,style))return
    const tag=node.localName
    let kind=role(node)
    if(tag==="iframe" || tag==="frame")kind="iframe"
    if(tag==="svg" && !node.hasAttribute("role"))kind="img"
    if(tag==="summary" && !node.hasAttribute("role"))kind="generic"
    if(tag==="optgroup")kind="group"
    if(tag==="input" && node.type==="file")kind="button"
    if(tag==="input" && node.type==="password")kind="textbox"
    const explicit=node.hasAttribute("aria-label") || node.hasAttribute("aria-labelledby") || node.labels?.length
    if(["region","form"].includes(kind) && !explicit && !node.hasAttribute("role") && !node.title)kind="generic"
    const block=!style.display.startsWith("inline") && style.display!=="contents"
    const hit=style.cursor==="pointer"
    const named=explicit || namedByContent.has(kind) || tag==="img" || tag==="input" || tag==="textarea"
    let name=text(named?label(node):node.title)
    if(tag==="input" && node.type==="file" && !name)name=node.multiple?"Choose Files":"Choose File"
    if((tag==="option" || tag==="optgroup") && node.label)name=text(node.label)
    const item={role:kind}
    if(name)item.name=name
    const preserve=ai && kind==="generic" && tag!=="html" && !!node.getClientRects().length
    const omit=unprinted.has(kind) && !preserve
    const content=[]
    if(!omit){
      budget-=96
      flags(node,kind,item)
      if(ai && style.pointerEvents!=="none")item._node=ids.id(node)
      if(ai && hit && !pointer)item.cursor="pointer"
    }
    if(["input","textarea"].includes(tag)){
      if(!["checkbox","radio","file","button","submit","reset","password","hidden","image"].includes(node.type)
          && node.value)append(content,node.value)
    }else if(tag!=="option" && kind!=="iframe"){
      append(content,pseudo(node,"::before"))
      for(const child of children(node))visit(child,content,nesting+1,pointer||hit)
      append(content,pseudo(node,"::after"))
    }
    if(omit){
      if(block)append(out," ")
      for(const c of content)append(out,c)
      if(block)append(out," ")
      return
    }
    const parts=content.map(c=>typeof c==="string"?text(c):c).filter(Boolean)
    if(preserve && !name && !item.cursor && !node.hasAttribute("tabindex") && parts.length===1 && typeof parts[0]!=="string"){
      append(out,parts[0])
      return
    }
    if(preserve && !parts.length && !name && !item.cursor && !node.hasAttribute("tabindex") && !item.active)return
    if(parts.length===1 && typeof parts[0]==="string"){
      if(parts[0]!==name)item.text=parts[0]
    }else if(parts.length){
      if(ai && name && !explicit && namedByContent.has(kind))delete item.name
      item.children=parts
    }
    append(out,item)
  }
  const output=[]
  const start=root||document.body||document.documentElement
  for(let p=start;p;p=p.parentElement||p.getRootNode().host){
    if(excluded(p,getComputedStyle(p)))return {tree:[],baseURI:document.baseURI}
  }
  visit(start,output,0,false)
  function limited(items,depth){
    return items.map(c=>{
      if(typeof c==="string")return depth===0?{role:"text",text:text(c)}:c
      if(c.children){
        if(depth>=opts.depth)delete c.children
        else c.children=limited(c.children,depth+1)
      }
      return c
    }).filter(c=>c.role!=="text" || c.text)
  }
  return {tree:limited(output,0),baseURI:document.baseURI}
}
