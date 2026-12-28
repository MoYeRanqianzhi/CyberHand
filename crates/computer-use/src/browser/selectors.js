// Controller queries run in an isolated world. Console queries run in
// the caller's document with no host binding. Selector text and action
// arguments arrive separately as protocol values. In particular a locator
// string is never evaluated as JavaScript.
function (steps, operation, options, ...refs) {
  const tidy = value => String(value ?? "").replace(/[\u200b\u00ad]/g,"").replace(/\s+/g," ").trim()
  const unique = items => Array.from(new Set(items))
  const all = root => {
    const nodes = []
    function walk(node) {
      for (const child of node.children ?? []) {
        nodes.push(child)
        walk(child)
        if (child.shadowRoot) walk(child.shadowRoot)
      }
    }
    walk(root)
    if (root.shadowRoot) walk(root.shadowRoot)
    return nodes
  }
  const label = node => {
    const ids = node.getAttribute("aria-labelledby")
    if (ids) return tidy(ids.split(/\s+/).map(id=>node.getRootNode().getElementById(id)?.textContent).join(" "))
    const named = node.getAttribute("aria-label")
    if (named) return tidy(named)
    if (node.labels?.length) return tidy(Array.from(node.labels,l=>l.innerText || l.textContent).join(" "))
    // A select's options and a textarea's initial value are contents,
    // not their accessible names. Using them would make a locator
    // depend on changing form data and fail in another binding.
    if (node.localName==="select" || node.localName==="textarea")
      return tidy(node.title || node.placeholder)
    if (node.alt) return tidy(node.alt)
    if (node.localName === "input" && ["button","submit","reset"].includes(node.type)) return node.value
    return tidy(node.innerText || node.textContent || node.title || node.placeholder)
  }
  // ID references resolve in the element's own tree, including in a
  // shadow root. Hidden referenced text still participates in a label.
  function referenced(node,attribute) {
    const ids=node.getAttribute(attribute)?.trim()
    if(!ids)return ""
    return tidy(unique(ids.split(/\s+/)).map(id=>{
      const target=node.getRootNode().getElementById(id)
      return target?.getAttribute("aria-label") || target?.textContent
    }).join(" "))
  }
  function description(node) {
    return referenced(node,"aria-describedby") || tidy(node.getAttribute("aria-description")) ||
        (node.title!==label(node)?tidy(node.title):"")
  }
  function errorMessage(node) {
    const invalid=node.getAttribute("aria-invalid")?.toLowerCase()
    return node.validity?.valid===false || (invalid && invalid!=="false") ?
        referenced(node,"aria-errormessage") : ""
  }
  function elementText(node) {
    if(["SCRIPT","STYLE","NOSCRIPT","HEAD","TITLE"].includes(node.tagName))return ""
    if(node.localName==="input" && ["button","submit"].includes(node.type))return node.value
    let value=""
    for(const child of node.childNodes) {
      if(child.nodeType===3)value+=child.nodeValue
      if(child.nodeType===1)value+=elementText(child)
    }
    if(node.shadowRoot)value+=elementText(node.shadowRoot)
    return value
  }
  const roles = {button:"button",textarea:"textbox",img:"img",nav:"navigation",main:"main",article:"article",
    summary:"button",select:"combobox",option:"option",ul:"list",ol:"list",li:"listitem",table:"table",tr:"row",
    th:"columnheader",td:"cell",progress:"progressbar",dialog:"dialog",aside:"complementary",header:"banner",
    footer:"contentinfo",form:"form",fieldset:"group",details:"group",section:"region",output:"status",
    p:"paragraph",hr:"separator",figure:"figure",meter:"meter",search:"search",menu:"list",datalist:"listbox"}
  const validRoles = new Set((
    "alert alertdialog application article banner blockquote button caption cell checkbox code columnheader combobox "+
    "complementary contentinfo definition deletion dialog directory document emphasis feed figure form generic grid gridcell "+
    "group heading img image insertion link list listbox listitem log main mark marquee math menu menubar menuitem "+
    "menuitemcheckbox menuitemradio meter navigation none note option paragraph presentation progressbar radio radiogroup "+
    "region row rowgroup rowheader scrollbar search searchbox separator slider spinbutton status strong subscript suggestion "+
    "superscript switch tab table tablist tabpanel term textbox time timer toolbar tooltip tree treegrid treeitem"
  ).split(" "))
  const role = el => {
    // Role tokens are untrusted page text. Only the first recognized
    // role overrides native semantics, including in exported YAML keys.
    const declared = el.getAttribute("role")?.toLowerCase().split(/\s+/).find(r=>validRoles.has(r))
    if (declared) return declared
    if (/^h[1-6]$/.test(el.localName)) return "heading"
    if (el.localName==="a" || el.localName==="area") return el.hasAttribute("href")?"link":"generic"
    if (el.localName==="select" && (el.multiple || el.size>1)) return "listbox"
    if (el.localName==="input") return ({radio:"radio",checkbox:"checkbox",submit:"button",reset:"button",
      button:"button",image:"button",range:"slider",number:"spinbutton",search:"searchbox",hidden:"none",
      password:"none",file:"none",color:"none"})[el.type] || (el.list?"combobox":"textbox")
    return roles[el.localName] || "generic"
  }
  const match = (value,wanted,exact) => {
    if (value == null) return false
    if (wanted?.regex !== undefined) return new RegExp(wanted.regex,wanted.flags || "").test(value)
    return exact ? tidy(value)===tidy(wanted) : tidy(value).toLowerCase().includes(tidy(wanted).toLowerCase())
  }
  const parent = el => el.parentElement || el.getRootNode().host
  const visible = el => {
    if (!el.isConnected || getComputedStyle(el).visibility !== "visible") return false
    if (getComputedStyle(el).display==="contents") return Array.from(el.children).some(visible)
    const r = el.getBoundingClientRect()
    return r.width>0 && r.height>0
  }
  const disabled = el => el.matches(":disabled") || !!el.closest('[aria-disabled="true"], [inert]')
  const editable = el => !disabled(el) && !el.readOnly && el.getAttribute("aria-readonly")!=="true" &&
    (el.isContentEditable || ["INPUT","TEXTAREA","SELECT"].includes(el.tagName))
  const checked = el => el.checked ?? (el.getAttribute("aria-checked")==="true")
  const rect = el => {
    const {x,y,width,height}=el.getBoundingClientRect()
    return {x,y,width,height}
  }
  function matchesRole(el,v,opt) {
    if (role(el)!==v || (!opt.includeHidden && (!visible(el) || el.closest('[aria-hidden="true"]')))) return false
    if (opt.name!==undefined && !match(label(el),opt.name,opt.exact)) return false
    if (opt.description!==undefined && !match(description(el),opt.description,opt.exact)) return false
    if (opt.level!==undefined && Number(el.getAttribute("aria-level")||el.localName[1])!==opt.level) return false
    for (const attr of ["checked","selected","expanded","pressed","disabled","busy","current"]) {
      if (opt[attr]===undefined) continue
      const mixed=(attr==="checked" && el.indeterminate) ||
        (["checked","pressed"].includes(attr) && el.getAttribute("aria-"+attr)==="mixed")
      const state=mixed?"mixed":attr==="checked"?checked(el):attr==="disabled"?disabled(el):
        attr==="selected"&&"selected" in el?el.selected:el.getAttribute("aria-"+attr)==="true"
      if (opt[attr]!==state) return false
    }
    return true
  }
  function query(root,step) {
    const {by,value:v,options:opt={}}=step
    if(by==="custom"){
      const engine=refs[step.engine]
      if(typeof engine?.queryAll!=="function")throw Error("A selector engine needs queryAll(root, selector)")
      const matches=Array.from(engine.queryAll(root,v))
      for(const node of matches)if(node?.nodeType!==1 || node.ownerDocument!==document)
        throw Error("Selector engines must return elements from the current document")
      return matches
    }
    if (by==="ref") {
      const node=refs[v]
      if (!node || !node.isConnected) throw new Error("Stale element reference")
      for(let p=node; p; p=parent(p))if(root===document ? p.ownerDocument===root : p!==node&&p===root)return [node]
      return []
    }
    if (by==="xpath") {
      const result=document.evaluate(v,root,null,XPathResult.ORDERED_NODE_SNAPSHOT_TYPE,null)
      return Array.from({length:result.snapshotLength},(_,i)=>result.snapshotItem(i)).filter(n=>n.nodeType===1)
    }
    if (by==="css") {
      const roots=[root]
      const output=[]
      for (const scope of roots) {
        output.push(...scope.querySelectorAll(v))
        if (opt.light) continue
        if (scope.shadowRoot) roots.push(scope.shadowRoot)
        for (const node of scope.querySelectorAll("*")) if (node.shadowRoot) roots.push(node.shadowRoot)
      }
      return output
    }
    const elements=all(root)
    switch (by) {
      case "role": return elements.filter(el=>matchesRole(el,v,opt))
      case "text": {
        const contains=el=>!["SCRIPT","STYLE","NOSCRIPT","HEAD","TITLE"].includes(el.tagName)&&
          match(el.tagName==="INPUT"&&["button","submit"].includes(el.type)?el.value:el.textContent,v,opt.exact)
        return elements.filter(el=>contains(el)&&!Array.from(el.children).some(contains))
      }
      case "label": return elements.filter(el=>(el.labels?.length || el.hasAttribute("aria-labelledby") || el.hasAttribute("aria-label")) && match(label(el),v,opt.exact))
      case "testId": {
        const names=(opt.attribute||"data-testid").split(",").map(name=>name.trim())
        return elements.filter(el=>names.some(name=>match(el.getAttribute(name),v,true)))
      }
      case "altText": case "placeholder": case "title": return elements.filter(el=>match(el.getAttribute(by==="altText"?"alt":by),v,opt.exact))
      default: throw new Error("Unknown selector type: "+by)
    }
  }
  function resolve(path,root=document) {
    let selected=[root]
    for (const step of path) {
      const v=step.value
      switch (step.by) {
        case "within": selected=unique(selected.flatMap(el=>resolve(v,el))); break
        case "nth": selected=[selected.at(v)].filter(Boolean); break
        case "filter": selected=selected.filter(el=>
          (v.visible===undefined || v.visible===visible(el)) &&
          (v.hasText===undefined || match(el.textContent,v.hasText,false)) &&
          (v.hasNotText===undefined || !match(el.textContent,v.hasNotText,false)) &&
          (!v.has || resolve(v.has,el).length) && (!v.hasNot || !resolve(v.hasNot,el).length))
          break
        case "and": {const other=new Set(resolve(v,root)); selected=selected.filter(el=>other.has(el));break}
        case "or": selected=unique(selected.concat(resolve(v,root))).sort((a,b)=>a.compareDocumentPosition(b)&2?1:-1);break
        default: selected=unique(selected.flatMap(el=>query(el,step)))
      }
    }
    return selected
  }
  // Choose a step only after resolving it with the very same matching
  // rules the caller will use later. Duplicate test IDs, hidden names
  // and selectors matching in another open shadow tree are common.
  function normalized(el) {
    if(!el.isConnected)throw Error("The selected element is no longer attached")
    const sole=step=>{
      const nodes=query(document,step)
      return nodes.length===1 && nodes[0]===el
    }
    const element=el.localName
    if(["body","html"].includes(element))return [{by:"css",value:element}]
    const attribute=options.attribute||"data-testid"
    for(const attr of attribute.split(",").map(s=>s.trim())){
      const value=el.getAttribute(attr)
      const step={by:"testId",value,options:{attribute}}
      if(value && value.length<=256 && sole(step))return [step]
    }
    const named=(by,value,opts={})=>{
      if(!value || value.length>160 || opts.name?.length>160)return
      for(const settings of [opts,{...opts,exact:true}]){
        const step={by,value,options:settings}
        if(sole(step))return [step]
      }
    }
    const r=role(el),name=label(el)
    const semantic=!["none","generic","presentation","paragraph"].includes(r) &&
        !(el.placeholder && name===tidy(el.placeholder))
    if(semantic && name){
      const candidate=named("role",r,{name})
      if(candidate)return candidate
    }
    if(!["iframe","frame"].includes(element)){
      for(const [by,value] of [["label",name],["placeholder",el.getAttribute("placeholder")],
          ["altText",el.getAttribute("alt")],["title",el.getAttribute("title")],["text",tidy(el.textContent)]]){
        if(by==="text" && ["select","textarea"].includes(element))continue
        const candidate=named(by,value)
        if(candidate)return candidate
      }
    }
    if(semantic && !name){
      const step={by:"role",value:r}
      if(sole(step))return [step]
    }
    const tag=CSS.escape(element)
    const candidates=[]
    if(el.id)candidates.push("#"+CSS.escape(el.id))
    if(el.getAttribute("name")){
      const value=el.getAttribute("name")
      if(!/[\x00-\x1f]/.test(value))candidates.push(tag+'[name='+JSON.stringify(value)+']')
    }
    for(const value of candidates){
      const step={by:"css",value}
      if(sole(step))return [step]
    }
    // A shadow host can only be crossed by a new query step. Keep
    // nth relative to the chosen host rather than the whole document.
    const host=el.getRootNode().host
    const path=host?normalized(host):[]
    const step={by:"css",value:tag}
    const matches=query(host||document,step)
    const index=matches.indexOf(el)
    if(index<0)throw Error("Cannot address this element")
    path.push(step)
    if(matches.length>1)path.push({by:"nth",value:index})
    return path
  }
  // Inspector snapshots and locator checks use the same computed names.
  // Classification needs no form value. In particular a label can
  // direct input to a password field in a different part of the tree.
  function sensitive(el) {
    const field=el.control||el
    const hint=[field.autocomplete,field.id,field.name,field.getAttribute("aria-label"),
      field.getAttribute("placeholder"),label(field)].join(" ")
    return field.type==="password" || /pass(word|code)?|token|cc-|one-time|secret|otp|cvc|cvv|密码|验证码/i.test(hint)
  }
  if (operation==="semantics") return {label,role,visible,disabled,tidy,sensitive}
  if (operation==="normalizer") return normalized
  // A channel peer can resolve a locator and supply the resulting
  // nodes directly. Apply the same atomic reads on both transports.
  const items=steps===null?refs[0]:resolve(steps)
  const list = () => items.map(el=>({role:role(el),name:label(el),text:el.textContent,value:el.value,visible:visible(el),box:rect(el)}))
  if (operation==="all") return list()
  if (operation==="count") return items.length
  if (operation==="nodes") return items
  if (operation==="mask-boxes") {
    if(items.length>4096)throw Error("Narrow the screenshot mask to 4096 elements")
    return items.map(rect)
  }
  if (operation==="texts") return items.map(el=>options.inner?el.innerText:el.textContent)
  // Highlights can cover a collection. A newer overlay replaces an older
  // one on the same element. The older disposable must not remove it.
  if (operation==="highlight" || operation==="hide-highlight") {
    const layers=globalThis.__chHighlights??=new Map()
    if(operation==="highlight" && !items.length)return {retry:"No matching element"}
    if(operation==="highlight" && layers.size+items.filter(el=>!layers.has(el)).length>512)
      throw new Error("Highlight at most 512 elements at once")
    for(const el of items) {
      layers.get(el)?.()
      if(operation==="hide-highlight")continue
      const box=document.createElement("div")
      box.setAttribute("data-cyberhand-highlight","")
      box.setAttribute("aria-hidden","true")
      box.style.cssText="outline:3px solid #ec5a24;background:#ffad3722"
      if(typeof options.style==="string")box.style.cssText+=";"+options.style
      else for(const [key,value] of Object.entries(options.style??{})){
        const css=key.replace(/[A-Z]/g,c=>"-"+c.toLowerCase())
        box.style.setProperty(css,String(value))
      }
      Object.assign(box.style,{position:"fixed",pointerEvents:"none",zIndex:2147483647})
      const update=()=>{
        if(!el.isConnected){remove();return}
        const r=rect(el)
        Object.assign(box.style,{top:r.y+"px",left:r.x+"px",width:r.width+"px",height:r.height+"px"})
      }
      const observer=new ResizeObserver(update)
      const remove=()=>{
        box.remove()
        observer.disconnect()
        removeEventListener("scroll",update,true)
        layers.delete(el)
      }
      remove.id=options.identifier
      layers.set(el,remove)
      observer.observe(el)
      addEventListener("scroll",update,true)
      update()
      document.documentElement.append(box)
    }
    return true
  }
  // A single lookup produces both presence and value. Matching them in
  // separate calls can silently switch to a replacement node midway.
  // Assertions must also distinguish an absent node from an absent
  // attribute, an empty string and a real false value.
  const reads={
    attached:()=>true,detached:()=>false,hovered:node=>node.matches(":hover"),
    visible,hidden:node=>!visible(node),enabled:node=>!disabled(node),disabled,editable,checked,
    focused:node=>node.getRootNode().activeElement===node,
    "bounding-box":node=>visible(node)?rect(node):null,
    "text-content":node=>node.textContent,"inner-text":node=>node.innerText,
    "inner-html":node=>node.innerHTML,"outer-html":node=>node.outerHTML,
    attribute:node=>node.getAttribute(options.name),
    css:node=>getComputedStyle(node,options.pseudo||null).getPropertyValue(options.name),
    "input-value":node=>(node.control||node).value,
    "accessible-name":label,"accessible-description":description,
    "accessible-error":errorMessage,role,
    class:node=>node.getAttribute("class")||"",
    text:node=>options.inner?node.innerText:elementText(node),
    empty:node=>["INPUT","TEXTAREA"].includes(node.tagName)?!node.value:!tidy(node.textContent),
    values:node=>{
      const field=node.control||node
      if(field.localName!=="select"||!field.multiple)throw Error("Expected a multiple select")
      return Array.from(field.selectedOptions,option=>option.value)
    },
    "check-state":node=>{
      const field=node.control||node
      if(!["checkbox","radio","switch","menuitemcheckbox","menuitemradio","treeitem","option"].includes(role(field)))
        throw Error("Expected a checkbox or radio button")
      return field.indeterminate||field.getAttribute("aria-checked")==="mixed"?"mixed":checked(field)
    }
  }
  if(operation==="assertion-value"){
    const key=options.property
    // IntersectionObserver includes clipping ancestors and the frame
    // boundary. The bounding box alone overstates the visible fraction.
    if(key==="intersection" && items.length===1)return new Promise((resolve,reject)=>{
      // A background WebKit document can have layout for several
      // seconds before its first paint. For ordinary, untransformed
      // top-level layout we can intersect the clipping rectangles
      // directly. Complex geometry still requires a real observation.
      const layout=el=>{
        if(window!==window.top || !el.isConnected)return
        const box=el.getBoundingClientRect()
        if(box.width<=0 || box.height<=0)return 0
        let left=Math.max(0,box.left),topEdge=Math.max(0,box.top)
        let right=Math.min(innerWidth,box.right),bottom=Math.min(innerHeight,box.bottom)
        for(let node=el;node;node=parent(node)){
          const s=getComputedStyle(node)
          if(s.transform!=="none" || s.clipPath!=="none" || s.clip!=="auto" ||
             ["fixed","absolute"].includes(s.position) || s.contain!=="none" ||
             (s.zoom && !["normal","1"].includes(s.zoom)))return
          if(node===el || node===document.documentElement || node===document.body)continue
          if(s.overflowX==="visible" && s.overflowY==="visible")continue
          const r=node.getBoundingClientRect()
          if(s.overflowX!=="visible"){
            left=Math.max(left,r.left+node.clientLeft)
            right=Math.min(right,r.left+node.clientLeft+node.clientWidth)
          }
          if(s.overflowY!=="visible"){
            topEdge=Math.max(topEdge,r.top+node.clientTop)
            bottom=Math.min(bottom,r.top+node.clientTop+node.clientHeight)
          }
        }
        return Math.max(0,right-left)*Math.max(0,bottom-topEdge)/(box.width*box.height)
      }
      const observer=new IntersectionObserver(([entry])=>{
        clearTimeout(check)
        clearTimeout(timer)
        observer.disconnect()
        resolve({value:entry.isIntersecting?entry.intersectionRatio:0})
      })
      // A background document can stop painting. Bound the registration
      // even if the controller drops its protocol request before a frame.
      const timer=setTimeout(()=>{
        clearTimeout(check)
        observer.disconnect()
        reject(Error("Viewport intersection was not delivered"))
      },Math.max(50,Math.min(1000,options.timeout??1000)))
      const check=setTimeout(()=>{
        const ratio=layout(items[0])
        if(ratio===undefined)return
        clearTimeout(timer)
        observer.disconnect()
        resolve({value:ratio})
      },Math.min(100,Math.max(20,(options.timeout??1000)/2)))
      observer.observe(items[0])
    })
    if(key!=="intersection" && !Object.prototype.hasOwnProperty.call(reads,key))throw Error("Unknown assertion property")
    const read=reads[key]
    if(options.list && read)return {value:items.map(read)}
    if(!items.length)return {missing:true}
    if(items.length===1)return {value:read(items[0])}
  }
  if (items.length>1) throw new Error("strict mode violation: locator matched "+items.length+" elements. Narrow the locator or choose nth().")
  const el=items[0]
  if (!el) {
    if (operation==="visible" || operation==="attached") return false
    if (operation==="hidden" || operation==="detached") return true
    return {retry:"No matching element"}
  }
  // Native key and text commands go to the page's current focus. A
  // focus handler can redirect it or detach the intended input before
  // the command is sent. Stop here instead of typing into a neighbour.
  function requireFocus(field) {
    if (!field.isConnected || field.getRootNode().activeElement!==field)
      throw Error("Target did not retain focus for input")
  }
  if(Object.prototype.hasOwnProperty.call(reads,operation))return reads[operation](el)
  switch (operation) {
    case "node": return el
    case "debug-input": return true
    case "file-input": {
      const input=el.control??el
      if(input.localName!=="input"||input.type!=="file")throw Error("Expected a file input")
      if(options.directory&&!input.webkitdirectory)throw Error("File input does not accept a directory")
      if(!options.directory&&input.webkitdirectory)throw Error("Directory input requires a directory")
      if(options.count>1&&!input.multiple&&!input.webkitdirectory)
        throw Error("File input does not allow multiple files")
      return input
    }
    case "read": return list()[0]
    case "focus": el.focus(); return true
    case "focus-input": {
      const field=el.control||el
      field.focus()
      requireFocus(field)
      return true
    }
    case "blur": el.blur(); return true
    case "capture-box": {
      if(!visible(el))return {retry:"Element is not visible"}
      const before=rect(el)
      if(before.x<0 || before.y<0 || before.x+before.width>innerWidth || before.y+before.height>innerHeight)
        el.scrollIntoView({block:"center",inline:"nearest",behavior:"instant"})
      const box=rect(el)
      return {box,x:box.x,y:box.y}
    }
    case "scroll": el.scrollIntoView({block:"center",inline:"nearest",behavior:"instant"});return true
    case "select-text": {
      if (el.select) el.select()
      else {
        const range=document.createRange()
        range.selectNodeContents(el)
        getSelection().removeAllRanges()
        getSelection().addRange(range)
      }
      return true
    }
    case "dispatch": {
      const init={bubbles:true,cancelable:true,composed:true,...options.init}
      const C=/^mouse|click/.test(options.type)?MouseEvent:/^key/.test(options.type)?KeyboardEvent:CustomEvent
      return el.dispatchEvent(new C(options.type,init))
    }
    case "generate-locator": return normalized(el)
    case "describe-locator": return {steps:normalized(el),sensitive:sensitive(el)}
  }
  if (!options.force && !visible(el)) return {retry:"Element is not visible"}
  if (!options.force && !["hover","scroll","drop","drag"].includes(operation) && disabled(el))
    return {retry:"Element is disabled"}
  if (operation==="fill") {
    const field=el.control||el
    if (!editable(field)) return {retry:"Element is not editable"}
    field.focus()
    if (field.isContentEditable) {
      const range=document.createRange()
      range.selectNodeContents(field)
      getSelection().removeAllRanges()
      getSelection().addRange(range)
    } else if (field.localName==="textarea" || (field.localName==="input" && ["text","search","url","password","email","tel","number"].includes(field.type))) {
      field.select()
    } else if (field.localName==="input" && ["color","date","datetime-local","month","range","time","week"].includes(field.type)) {
      field.value=options.text
      if (field.value!==options.text) throw new Error("Invalid field value")
      field.dispatchEvent(new Event("input",{bubbles:true}))
      field.dispatchEvent(new Event("change",{bubbles:true}))
      return {done:true}
    } else throw new Error("Expected an editable text field")
    requireFocus(field)
    return {insert:true}
  }
  if (operation==="select") {
    const field=el.control||el
    if (field.localName!=="select") throw new Error("Expected a select element")
    const wanted=Array.isArray(options.values)?options.values:[options.values]
    const selected=wanted.map(v=>Array.from(field.options).find(o=>typeof v==="string"?
      o.value===v||o.label===v: v && ["index","value","label"].every(k=>v[k]===undefined||o[k]===v[k])))
    if (selected.some(o=>!o)) return {retry:"Waiting for requested options"}
    if (!field.multiple && selected.length>1) throw new Error("Select only one option")
    field.selectedIndex=-1
    for (const option of selected) option.selected=true
    field.dispatchEvent(new Event("input",{bubbles:true}))
    field.dispatchEvent(new Event("change",{bubbles:true}))
    return selected.map(o=>o.value)
  }
  // A real hit test precedes trusted browser input. Retrying after dispatch
  // could double-submit a form, so retries stop at this boundary.
  el.scrollIntoView({block:"nearest",inline:"nearest",behavior:"instant"})
  const r=rect(el)
  const left=Math.max(r.x,0), top=Math.max(r.y,0)
  const right=Math.min(r.x+r.width,innerWidth), bottom=Math.min(r.y+r.height,innerHeight)
  if (right<=left || bottom<=top) return {retry:"Target lies outside the viewport"}
  const x=options.position?r.x+el.clientLeft+options.position.x:(left+right)/2
  const y=options.position?r.y+el.clientTop+options.position.y:(top+bottom)/2
  if (!options.force) {
    let hit=document.elementFromPoint(x,y)
    while (hit?.shadowRoot) {
      const inner=hit.shadowRoot.elementFromPoint(x,y)
      if (!inner || inner===hit) break
      hit=inner
    }
    for (; hit && hit!==el; hit=parent(hit)) {}
    if (!hit) return {retry:"Another element intercepts pointer events"}
  }
  return {x,y,box:r,checked:checked(el)}
}
