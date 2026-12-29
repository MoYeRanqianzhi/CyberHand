// Read the composed tree in a single browser task. This collector is
// isolated from the page for controller snapshots, even when the root
// came from a custom selector. Console queries operate locally and
// never publish node IDs to the controller.
function collectAria(root,opts,semantics) {
  const {computedRole,label,associatedLabels,exposed,visible,disabled,tidy,sensitive,children,pseudo,namedByContent,stateRoles,ariaState}=semantics
  const {ai,boxes}=opts
  const [a,b,c,d,e,f,g,h,i]=opts.transform??[1,0,0,1,0,0,0,0,1]
  const ids=ai?registry():null
  const seen=new Set()
  let budget=2<<20
  const skip=new Set(["script","style","head","noscript","template","title","meta","link","wbr"])
  function excluded(node,style){
    return style.display==="none" || style.visibility==="hidden" || style.visibility==="collapse" ||
      style.contentVisibility==="hidden" || (!ai && !exposed(node))
  }
  function text(value){
    const s=tidy(value)
    budget-=s.length
    if(budget<0)throw Error("ARIA snapshot exceeds 2 MiB. Narrow the locator")
    return s
  }
  function append(out,value){
    if(typeof value==="string" && typeof out.at(-1)==="string")out[out.length-1]+=value
    else if(value)out.push(value)
  }
  // A short link must resolve to the same resource within this
  // document, including its own <base> and any query or fragment.
  // In particular a path beginning with // can change the authority.
  function link(node){
    const raw=node.getAttribute("href")
    let value=raw
    if(ai){
      try{
        const base=new URL(node.ownerDocument.baseURI)
        const target=new URL(raw,base)
        value=target.href
        const candidates=[]
        if(value.startsWith(base.href))candidates.push(value.slice(base.href.length))
        if(base.origin===target.origin)candidates.push(target.pathname+target.search+target.hash)
        for(const candidate of candidates){
          if(new URL(candidate,base).href!==target.href)continue
          value=candidate
          break
        }
      }catch{ /* Keep the original spelling for non-resolvable links. */ }
    }
    // Inline payloads can dwarf the entire accessibility tree.
    const comma=/^data:/i.test(value)?value.indexOf(","):-1
    return text(comma<0?value:value.slice(0,comma+1)+"…")
  }
  const attrHidden=node=>node.getAttribute("aria-hidden")?.toLowerCase()==="true"
  function flags(node,kind,item){
    if(ai && attrHidden(node))item.ariaHidden=true
    if(disabled(node))item.disabled=true
    for(const key of Object.keys(stateRoles)){
      if(!stateRoles[key].has(kind))continue
      const value=ariaState(node,key)
      if(value)item[key]=value
    }
    if((ai || node!==document.body) && node.getRootNode().activeElement===node)item.active=true
    if(kind==="link" && node.hasAttribute("href"))item.url=link(node)
    if(node.placeholder && tidy(node.placeholder)!==item.name)item.placeholder=text(node.placeholder)
    if(boxes){
      const r=node.getBoundingClientRect()
      // Perspective changes the scale across one box. Extremes are
      // still at its corners while it is in front of the camera.
      let x=Infinity,y=Infinity,right=-Infinity,bottom=-Infinity
      for(const u of [r.left,r.right])for(const v of [r.top,r.bottom]){
        const w=g*u+h*v+i
        if(!(w>0))return
        const px=(a*u+c*v+e)/w,py=(b*u+d*v+f)/w
        x=Math.min(x,px);right=Math.max(right,px)
        y=Math.min(y,py);bottom=Math.max(bottom,py)
      }
      item.box={x,y,width:right-x,height:bottom-y}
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
    if(tag==="br"){append(out," ");return}
    let kind=computedRole(node)
    if(tag==="iframe" || tag==="frame")kind="iframe"
    const explicit=node.hasAttribute("aria-label") || node.hasAttribute("aria-labelledby") || associatedLabels(node).length
    const block=style.display!=="inline"
    const hit=style.cursor==="pointer"
    const name=text(label(node))
    const item={role:kind || "generic"}
    if(name)item.name=name
    // Inline wrappers often split a single actionable label across
    // several spans. Keep independent targets such as a focusable span
    // or a pointer cursor, but combine ordinary text in its parent.
    const interactive=node.hasAttribute("tabindex") || hit && !pointer || node.isContentEditable
    const preserve=ai && !kind && tag!=="html" && (block || interactive || explicit ||
      attrHidden(node) || tag==="label" && node.childElementCount>0) && !!node.getClientRects().length
    const omit=(!kind || kind==="none" || kind==="presentation") && !preserve ||
      ai && tag==="optgroup" && !visible(node)
    const content=[]
    if(!omit){
      budget-=96
      flags(node,kind,item)
      if(ai && style.pointerEvents!=="none" && visible(node))item._node=ids.id(node)
      if(ai && hit && !pointer)item.cursor="pointer"
    }
    if(["input","textarea"].includes(tag)){
      if(!["checkbox","radio","file","button","submit","reset","password","hidden"].includes(node.type)
          && node.value && !sensitive(node))append(content,node.value)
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
    // A plain legend already names its fieldset. Retain a legend
    // with its own actions or semantic children in the interactive tree.
    if(ai && tag==="fieldset" && name && node.firstElementChild?.localName==="legend" &&
        parts[0]?.role==="generic" && parts[0].text===name && !parts[0].cursor && !parts[0].active &&
        !node.firstElementChild.hasAttribute("tabindex"))parts.shift()
    if(preserve && !name && !interactive && !item.ariaHidden && parts.length===1 && typeof parts[0]!=="string"){
      append(out,parts[0])
      return
    }
    if(item.role==="generic" && !parts.length && !name && !interactive && !item.active)return
    if(parts.length===1 && typeof parts[0]==="string"){
      if(parts[0]!==name)item.text=parts[0]
    }else if(parts.length){
      if(ai && name && !explicit && namedByContent.has(kind) &&
          parts.some(part=>typeof part!=="string" && part.role!=="generic"))delete item.name
      item.children=parts
    }
    // A local observer may need the originating element for a match.
    // Keep DOM handles out of the serializable ARIA tree.
    opts.onNode?.(item,node)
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
