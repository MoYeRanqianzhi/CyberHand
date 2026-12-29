// Controller queries run in an isolated world. Console queries run in
// the caller's document with no host binding. Selector text and action
// arguments arrive separately as protocol values. In particular a locator
// string is never evaluated as JavaScript.
function (steps, operation, options, ...refs) {
  const tidy = value => String(value ?? "").replace(/[\u200b\u00ad]/g,"").replace(/\s+/g," ").trim()
  const unique = items => Array.from(new Set(items))
  // A single selector visits the ordinary tree before nested shadow
  // trees. A union interleaves matches at their host's DOM position.
  // Walk iteratively so a deep page cannot exhaust the caller's stack.
  function all(root,light=false,selector="*") {
    const nodes=[],trees=[root]
    while(trees.length){
      const tree=trees.pop()
      const children=tree.querySelectorAll(selector)
      for(const node of children)nodes.push(node)
      if(light)continue
      const hosts=selector==="*"?children:tree.querySelectorAll("*")
      for(let i=hosts.length-1;i>=0;i--)if(hosts[i].shadowRoot)trees.push(hosts[i].shadowRoot)
      if(tree.shadowRoot)trees.push(tree.shadowRoot)
    }
    return nodes
  }
  function union(nodes){
    const wanted=new Set(nodes),result=[],pending=[document]
    while(pending.length && wanted.size){
      const node=pending.pop()
      if(wanted.delete(node))result.push(node)
      if(node.shadowRoot)pending.push(node.shadowRoot)
      for(let i=node.children.length-1;i>=0;i--)pending.push(node.children[i])
    }
    // Custom engines may also return elements outside the live tree.
    return result.concat(Array.from(wanted))
  }
  // Form-associated custom elements expose labels through ElementInternals
  // in their own world. The inverse HTMLLabelElement.control association
  // is available here without invoking page code or attaching internals.
  // Scope it to one root and query. Recorder semantics outlive DOM edits.
  const customLabels=operation==="semantics"?null:new WeakMap()
  function associatedLabels(node){
    if(node.labels?.length)return node.labels
    if(!node.localName.includes("-"))return []
    const root=node.getRootNode()
    let byControl=customLabels?.get(root)
    if(!byControl){
      byControl=new Map()
      for(const label of root.querySelectorAll("label")){
        const control=label.control
        if(!control)continue
        if(!byControl.has(control))byControl.set(control,[])
        byControl.get(control).push(label)
      }
      customLabels?.set(root,byControl)
    }
    return byControl.get(node)??[]
  }
  // A referenced label can contribute its text even if its own role
  // prohibits a name. At the query root those roles always have an
  // empty name. Other roles such as listitem require an explicit name.
  const namedByContent=new Set(["button","link","heading","option","menuitem","menuitemcheckbox","menuitemradio",
    "checkbox","radio","switch","tab","treeitem","columnheader","rowheader","cell","gridcell","row","tooltip"])
  const unnamed=new Set(("caption code definition deletion emphasis generic insertion mark none paragraph "+
    "presentation strong subscript superscript term time").split(" "))
  function pseudo(node,where){
    const style=getComputedStyle(node,where)
    if(style.display==="none"||style.visibility!=="visible")return ""
    const content=style.content
    if(!content || !content.startsWith('"'))return ""
    const s=content.slice(1,-1).replace(/\\([0-9a-f]{1,6})\s?|\\(.)/gi,(_,hex,other)=>
        hex?String.fromCodePoint(Math.min(0x10ffff,parseInt(hex,16))):other)
    return style.display.startsWith("inline")?s:" "+s+" "
  }
  // Slotted nodes replace fallback content. The same node can also be
  // owned or referenced explicitly, so each traversal tracks identity.
  function children(node){
    // Text nodes have no computed style of their own. A closed details
    // renders only its first summary, even when raw text surrounds it.
    if(node.localName==="details" && !node.open){
      const summary=Array.from(node.children).find(child=>child.localName==="summary")
      return summary?[summary]:[]
    }
    const assigned=node.localName==="slot" && node.assignedNodes({flatten:true})
    const items=assigned?.length?assigned:(node.shadowRoot||node).childNodes
    const owned=idRefs(node,"aria-owns")
    return owned.length?[...items,...owned]:items
  }
  function alternative(root,includeHidden,reference=false){
    const seen=new Set()
    // Hidden ID targets supply their complete subtree. A visible
    // target still excludes individually hidden descendants.
    const source=(node,depth,viaId)=>read(node,depth,true,viaId,includeHidden || !exposed(node))
    function read(node,depth,fromLabel,viaId,hidden){
      if(seen.has(node))return ""
      if(depth>256 || seen.size>=65536)throw Error("Accessible name is too large. Narrow the locator")
      const tag=node.localName,kind=computedRole(node)
      if(["script","style","head","noscript","template"].includes(tag) || !hidden && !exposed(node))return ""
      // Allow a labelledby list to include its own element once. Ignore
      // further labelledby edges inside the referenced subtree.
      if(!viaId){
        const ids=idRefs(node,"aria-labelledby")
        if(ids.length){
          const text=ids.map(el=>source(el,depth+1,true)).join(" ")
          if(tidy(text))return text
        }
      }
      seen.add(node)
      // Only controls embedded in another name supply a live value.
      // Never include passwords or other classified private inputs.
      if(node!==root && !fromLabel){
        if(kind==="textbox" || kind==="searchbox"){
          if(sensitive(node))return ""
          return tag==="input" || tag==="textarea"?node.value:node.textContent
        }
        if(kind==="listbox" || kind==="combobox"){
          const selected=tag==="select"?Array.from(node.selectedOptions):Array.from(node.querySelectorAll('[role=option][aria-selected=true]'))
          if(selected.length)return selected.map(el=>source(el,depth+1,viaId)).join(" ")
          if(tag==="input")return sensitive(node)?"":node.value
        }
        if(["slider","spinbutton","scrollbar","progressbar","meter"].includes(kind))
          return sensitive(node)?"":node.getAttribute("aria-valuetext") || node.getAttribute("aria-valuenow") || node.value || ""
      }
      const author=node.getAttribute("aria-label")
      if(tidy(author))return author
      const title=node.getAttribute("title")||""
      if(tag==="input" && ["button","submit","reset"].includes(node.type))
        return node.value || (node.type==="submit"?"Submit":node.type==="reset"?"Reset":title)
      const associated=associatedLabels(node)
      if(associated.length){
        // Marking the control visited before following its labels keeps
        // a wrapping label from inserting the control's own value.
        const labels=Array.from(associated,el=>source(el,depth+1,viaId)).join(" ")
        if(tidy(labels))return labels
      }
      if(tag==="input" && node.type==="image")return node.alt || title || "Submit"
      if(tag==="input" && node.type==="file")return "Choose File"
      if(tag==="input" || tag==="textarea" || tag==="select")return title || node.placeholder || ""
      if(tag==="img" || tag==="area")return node.alt || title
      if((tag==="option" || tag==="optgroup") && node.hasAttribute("label"))return node.getAttribute("label")
      if(tag==="option")return node.label || title
      const nativeSource=tag==="fieldset"?"legend":tag==="table"?"caption":tag==="figure"?"figcaption":
        node instanceof SVGElement?"title":null
      if(nativeSource){
        const direct=Array.from(node.children).find(child=>child.localName===nativeSource)
        if(direct)return source(direct,depth+1,viaId)
        if(tag==="table" && node.getAttribute("summary"))return node.getAttribute("summary")
      }
      if(fromLabel || node!==root || tag==="summary" || namedByContent.has(kind)){
        let result=pseudo(node,"::before")
        for(const child of children(node)){
          if(child.nodeType===3)result+=child.data
          if(child.nodeType!==1)continue
          const part=read(child,depth+1,false,viaId,hidden)
          if(child.localName==="br"){result+=" ";continue}
          // Even empty block boxes separate adjacent inline runs.
          // Keep that boundary when the child contributes no text.
          const display=getComputedStyle(child).display
          result+=display==="inline"?part:" "+part+" "
        }
        result+=pseudo(node,"::after")
        if(tidy(result))return result
      }
      return title
    }
    return tidy(reference?source(root,0,true):read(root,0,false,false,includeHidden))
  }
  function label(node,includeHidden=false){
    return unnamed.has(computedRole(node))?"":alternative(node,includeHidden)
  }
  function referenced(node,attribute,includeHidden){
    return tidy(idRefs(node,attribute).map(el=>alternative(el,includeHidden,true)).join(" "))
  }
  function description(node,includeHidden=false) {
    if(node.hasAttribute("aria-describedby"))return referenced(node,"aria-describedby",includeHidden)
    return tidy(node.getAttribute("aria-description") ?? node.getAttribute("title"))
  }
  function errorMessage(node) {
    const invalid=node.getAttribute("aria-invalid")?.toLowerCase()
    return node.validity?.valid===false || (invalid && invalid!=="false") ?
        referenced(node,"aria-errormessage",false) : ""
  }
  // getByLabel matches each label's DOM text separately. The combined
  // accessible name also considers generated content and embedded
  // controls, so it is not an interchangeable query.
  function matchesLabel(node,value,exact){
    const refs=idRefs(node,"aria-labelledby")
    if(refs.length)return refs.some(el=>match(elementText(el),value,exact))
    const author=node.getAttribute("aria-label")
    if(tidy(author))return match(author,value,exact)
    return Array.from(associatedLabels(node)).some(el=>match(elementText(el),value,exact))
  }
  // Cache only for this resolution. Page changes between retries must
  // affect both the text of a container and its smallest matching child.
  // An immediate text run can cross comments, but not another element.
  const textNodes=new Map()
  function textInfo(node) {
    const cached=textNodes.get(node)
    if(cached)return cached
    const item={full:"",runs:[],skip:["SCRIPT","STYLE","NOSCRIPT","HEAD"].includes(node.tagName) ||
      (node.nodeType===1 && document.head?.contains(node))}
    textNodes.set(node,item)
    if(item.skip)return item
    if(node.localName==="input" && ["button","submit","reset"].includes(node.type)){
      item.full=node.value
      item.runs.push(node.value)
      return item
    }
    let buffer=""
    const finish=()=>{if(buffer)item.runs.push(buffer);buffer=""}
    for(const child of node.childNodes){
      if(child.nodeType===3){
        item.full+=child.nodeValue
        buffer+=child.nodeValue
      }else if(child.nodeType===1){
        finish()
        item.full+=textInfo(child).full
      }
    }
    finish()
    if(node.shadowRoot)item.full+=textInfo(node.shadowRoot).full
    return item
  }
  const elementText=node=>textInfo(node).full
  function textPredicate(wanted,exact,immediate=false,container=false) {
    const regex=wanted?.regex!==undefined?new RegExp(wanted.regex,wanted.flags||""):null
    const value=regex?null:exact?tidy(wanted):tidy(wanted).toLowerCase()
    const fits=el=>{
      const item=textInfo(el)
      if(item.skip)return false
      if(regex){regex.lastIndex=0;return regex.test(item.full)}
      if(immediate)return item.runs.length?item.runs.some(part=>tidy(part)===value):value===""
      const full=tidy(item.full)
      return exact?full===value:full.toLowerCase().includes(value)
    }
    return el=>fits(el) && (container || immediate ||
      (!Array.from(el.children).some(fits) && !(el.shadowRoot && fits(el.shadowRoot))))
  }
  // Implicit roles describe controls even when they have no rendered
  // box. Keep the fallback used for formatting snapshots separate from
  // role=generic, which only matches an explicitly assigned role.
  const roles={
    html:"document",button:"button",textarea:"textbox",nav:"navigation",main:"main",article:"article",
    option:"option",ul:"list",ol:"list",li:"listitem",table:"table",tr:"row",thead:"rowgroup",
    tbody:"rowgroup",tfoot:"rowgroup",caption:"caption",progress:"progressbar",dialog:"dialog",
    aside:"complementary",fieldset:"group",details:"group",optgroup:"group",output:"status",
    p:"paragraph",hr:"separator",figure:"figure",meter:"meter",search:"search",menu:"list",datalist:"listbox",
    dt:"term",dfn:"term",dd:"definition",blockquote:"blockquote",code:"code",em:"emphasis",strong:"strong",
    math:"math",mark:"mark",del:"deletion",ins:"insertion",time:"time",sub:"subscript",sup:"superscript",svg:"img"
  }
  const validRoles = new Set((
    "alert alertdialog application article banner blockquote button caption cell checkbox code columnheader combobox "+
    "complementary contentinfo definition deletion dialog directory document emphasis feed figure form generic grid gridcell "+
    "group heading img insertion link list listbox listitem log main mark marquee math menu menubar menuitem "+
    "menuitemcheckbox menuitemradio meter navigation none note option paragraph presentation progressbar radio radiogroup "+
    "region row rowgroup rowheader scrollbar search searchbox separator slider spinbutton status strong subscript suggestion "+
    "superscript switch tab table tablist tabpanel term textbox time timer toolbar tooltip tree treegrid treeitem"
  ).split(" "))
  const parent=el=>el.parentElement || el.getRootNode().host
  const composedParent=el=>el.assignedSlot || parent(el)
  function explicitRole(el){
    // Only recognized tokens may become keys in an exported snapshot.
    return el.getAttribute("role")?.toLowerCase().split(/\s+/).find(r=>validRoles.has(r))
  }
  function conflict(el){
    return el.tabIndex>=0 || el.isContentEditable || el.matches("button,input,select,textarea,a[href],area[href],summary") ||
      el.matches("[aria-label],[aria-labelledby],[aria-live],[aria-disabled],[aria-describedby],[aria-controls],[aria-owns]")
  }
  const structuralParents={li:["ol","ul","menu"],tr:["table","thead","tbody","tfoot"],
    td:["tr"],th:["tr"],tbody:["table"],thead:["table"],tfoot:["table"],caption:["table"],
    dt:["dl"],dd:["dl"],option:["select","optgroup","datalist"],optgroup:["select"]}
  function implicitRole(el) {
    const tag=el.localName
    if(/^h[1-6]$/.test(tag))return "heading"
    if(tag==="a" || tag==="area")return el.hasAttribute("href") || el.hasAttribute("xlink:href")?"link":undefined
    if(tag==="img")return el.getAttribute("alt")==="" && !el.title && !conflict(el)?"presentation":"img"
    if(tag==="select")return el.multiple || el.size>1?"listbox":"combobox"
    if(tag==="input"){
      if(el.type==="hidden")return
      if(el.list && ["search","text","email","url","tel"].includes(el.type))return "combobox"
      return ({radio:"radio",checkbox:"checkbox",submit:"button",reset:"button",file:"button",
        button:"button",image:"button",range:"slider",number:"spinbutton",search:"searchbox"})[el.type] || "textbox"
    }
    if(tag==="th")return ["row","rowgroup"].includes(el.scope)?"rowheader":"columnheader"
    if(tag==="td"){
      const table=el.closest("table")
      return table && ["grid","treegrid"].includes(explicitRole(table))?"gridcell":"cell"
    }
    if(tag==="header" || tag==="footer"){
      for(let p=parent(el);p;p=parent(p))
        if(p.matches("article,aside,main,nav,section") ||
           ["article","complementary","main","navigation","region"].includes(explicitRole(p)))return
      return tag==="header"?"banner":"contentinfo"
    }
    if(tag==="section" || tag==="form"){
      if(tidy(el.getAttribute("aria-label")) || idRefs(el,"aria-labelledby").length)return tag==="form"?"form":"region"
      return
    }
    return Object.hasOwn(roles,tag)?roles[tag]:undefined
  }
  function computedRole(el){
    const declared=explicitRole(el)
    if(declared){
      if(!["none","presentation"].includes(declared) || !conflict(el))return declared
      return implicitRole(el)
    }
    // Presentational lists and tables suppress required structural
    // descendants, but not arbitrary nested buttons or links.
    let child=el
    for(let p=parent(child);p && Object.hasOwn(structuralParents,child.localName) &&
        structuralParents[child.localName].includes(p.localName);p=parent(p)){
      const ancestor=explicitRole(p)
      if(ancestor){
        if(["none","presentation"].includes(ancestor) && !conflict(p))return ancestor
        break
      }
      child=p
    }
    return implicitRole(el)
  }
  const role=el=>computedRole(el)||"generic"
  function level(el){
    if(/^h[1-6]$/.test(el.localName))return Number(el.localName[1])
    const number=Number(el.getAttribute("aria-level"))
    return Number.isInteger(number) && number>0?number:0
  }
  function idRefs(el,attribute){
    const ids=el.getAttribute(attribute)?.trim()
    if(!ids)return []
    const tree=el.getRootNode()
    return unique(ids.split(/\s+/).map(id=>tree.getElementById?.(id)).filter(Boolean))
  }
  const match = (value,wanted,exact) => {
    if (value == null) return false
    if (wanted?.regex !== undefined) return new RegExp(wanted.regex,wanted.flags || "").test(value)
    return exact ? tidy(value)===tidy(wanted) : tidy(value).toLowerCase().includes(tidy(wanted).toLowerCase())
  }
  function visibleText(node){
    if(!node.data)return false
    const range=document.createRange()
    range.selectNode(node)
    const box=range.getBoundingClientRect()
    return box.width>0 && box.height>0
  }
  function visible(el){
    if(!el.isConnected)return false
    const style=getComputedStyle(el)
    if(style.display==="contents")return Array.from(el.childNodes).some(n=>
        n.nodeType===1?visible(n):n.nodeType===3 && visibleText(n))
    if(style.visibility!=="visible" || !painted(el))return false
    const r=el.getBoundingClientRect()
    return r.width>0 && r.height>0
  }
  function painted(el){
    if(el.checkVisibility)return el.checkVisibility()
    for(let p=el;p;p=composedParent(p)){
      if(p.parentElement?.localName==="details" && !p.parentElement.open && p.localName!=="summary")return false
    }
    return true
  }
  // ARIA queries include controls without a pointer target (notably
  // options in a collapsed select). Hidden or unslotted ancestors also
  // apply across a shadow boundary. A child can independently override
  // visibility:hidden, but not display:none or aria-hidden.
  // The recorder retains semantics across events. Never retain
  // a visibility decision across a DOM change in that mode.
  let hiddenBranches=operation==="semantics"?null:new WeakMap()
  function suppressed(el){
    if(hiddenBranches?.has(el))return hiddenBranches.get(el)
    const p=composedParent(el)
    const hidden=el.getAttribute("aria-hidden")?.toLowerCase()==="true" ||
        !!el.parentElement?.shadowRoot && !el.assignedSlot || getComputedStyle(el).display==="none" ||
        !!p && suppressed(p)
    hiddenBranches?.set(el,hidden)
    return hidden
  }
  function exposed(el){
    if(suppressed(el))return false
    if(el.localName==="option" || el.localName==="slot")return true
    const style=getComputedStyle(el)
    if(style.display==="contents")return Array.from(el.childNodes).some(n=>
        n.nodeType===1?exposed(n):n.nodeType===3 && visibleText(n))
    return style.visibility==="visible" && painted(el)
  }
  const canDisable=new Set(("application button checkbox columnheader combobox grid gridcell group link listbox "+
    "menu menubar menuitem menuitemcheckbox menuitemradio option radiogroup radio row rowheader scrollbar "+
    "searchbox separator slider spinbutton switch tab tablist textbox toolbar tree treegrid treeitem").split(" "))
  function disabled(el){
    if(el.matches(":disabled"))return true
    // A nearer explicit false cancels inherited aria-disabled, but
    // cannot re-enable a native control disabled by its fieldset.
    if(!canDisable.has(role(el)))return false
    for(let p=el;p;p=composedParent(p)){
      const flag=p.getAttribute("aria-disabled")?.toLowerCase()
      if(flag==="true" || flag==="false")return flag==="true"
    }
    return false
  }
  // Inert subtrees reject input independently of the ARIA disabled
  // state. Keep this check on the action path even for nested slots.
  function inert(el){
    for(let p=el;p;p=composedParent(p))if(p.inert)return true
    return false
  }
  const editable = el => !disabled(el) && !el.readOnly && el.getAttribute("aria-readonly")!=="true" &&
    (el.isContentEditable || ["INPUT","TEXTAREA","SELECT"].includes(el.tagName))
  // Labels may contain spans as well as independent interactive
  // descendants. Stop at the nearest control before following a label.
  function control(node){
    if(node.isContentEditable)return node
    const owner=node.closest("input, textarea, select, option, optgroup, button, a, label, [role=checkbox], [role=radio], [role=button], [role=link], [role=switch]")
    return owner?.localName==="label"?owner.control||node:owner||node
  }
  function checked(node){
    const field=control(node)
    if(field.matches('input[type="checkbox"],input[type="radio"]'))return field.checked
    if(!stateRoles.checked.has(role(field)))
      throw Error("Not a checkbox or radio button")
    return field.getAttribute("aria-checked")?.toLowerCase()==="true"
  }
  const rect = el => {
    const {x,y,width,height}=el.getBoundingClientRect()
    return {x,y,width,height}
  }
  // ARIA states only apply to specific roles. A native state takes
  // precedence over a conflicting ARIA attribute on the same control.
  const stateRoles={
    level:"heading listitem row treeitem",
    checked:"checkbox menuitemcheckbox menuitemradio option radio switch treeitem",
    pressed:"button",
    selected:"columnheader gridcell option row rowheader tab treeitem",
    expanded:"application button checkbox columnheader combobox gridcell link listbox menuitem menuitemcheckbox menuitemradio row rowheader switch tab treeitem",
    required:"checkbox columnheader combobox gridcell listbox radiogroup rowheader searchbox spinbutton switch textbox tree treegrid",
    invalid:"application checkbox columnheader combobox gridcell listbox radiogroup rowheader searchbox slider spinbutton switch textbox tree"
  }
  for(const key of Object.keys(stateRoles))stateRoles[key]=new Set(stateRoles[key].split(" "))
  function ariaState(node,key){
    if(key==="disabled")return disabled(node)
    if(key==="level")return level(node)
    if(key==="checked" && node.localName==="input" && ["checkbox","radio"].includes(node.type))
      return node.indeterminate?"mixed":node.checked
    if(key==="selected" && node.localName==="option")return node.selected
    const value=node.getAttribute("aria-"+key)?.toLowerCase()
    if(key==="expanded" && value!=="true" && value!=="false")return
    if(key==="required" && node.required)return true
    if(key==="invalid")return ["spelling","grammar"].includes(value)?value:!!value && value!=="false"
    if((key==="checked" || key==="pressed") && value==="mixed")return "mixed"
    return value==="true"
  }
  // A literal role= selector may compare two fields with independent
  // operators and case modes. getByRole uses its shared exact option.
  function roleText(value,opt,key){
    const mode=opt.match?.[key]
    if(!mode)return match(value,opt[key],opt.exact)
    const fold=s=>mode.caseSensitive?tidy(s):tidy(s).toLowerCase()
    const subject=fold(value),wanted=fold(opt[key])
    switch(mode.op){
      case "=": return subject===wanted
      case "*=": return subject.includes(wanted)
      case "^=": return subject.startsWith(wanted)
      case "$=": return subject.endsWith(wanted)
      case "~=": return subject.split(" ").includes(wanted)
      case "|=": return subject===wanted || subject.startsWith(wanted+"-")
      default: throw Error("Invalid role comparison")
    }
  }
  function matchesRole(el,v,opt) {
    if (computedRole(el)!==v || (!opt.includeHidden && !exposed(el))) return false
    if (opt.name!==undefined && !roleText(label(el,opt.includeHidden),opt,"name")) return false
    if (opt.description!==undefined && !roleText(description(el,opt.includeHidden),opt,"description")) return false
    for(const attr of ["level","checked","selected","expanded","pressed","disabled","busy","current"])
      if(opt[attr]!==undefined && opt[attr]!==ariaState(el,attr))return false
    return true
  }
  // Keep native CSS matching for ordinary compound selectors. Split
  // only at the outer grammar level. Delimiters in attributes, escaped
  // identifiers, strings and functional pseudo-classes remain literal.
  function cssEnd(s,start) {
    const pairs={"(":")","[":"]","'":"'","\"":"\""}
    const stack=[pairs[s[start]]]
    for(let i=start+1;i<s.length;i++){
      const c=s[i],end=stack.at(-1)
      if(c==="\\"){i++;continue}
      if(c===end){
        stack.pop()
        if(!stack.length)return i+1
      }else if(end!=="'" && end!=='"' && pairs[c])stack.push(pairs[c])
    }
    throw Error("Unclosed CSS expression")
  }
  // CSS hex escapes can consume a space. It terminates the escape
  // without starting a descendant combinator (e.g. CSS.escape("123")).
  function escapeEnd(s,slash) {
    let i=slash+1
    while(i<s.length && i<=slash+6 && /[0-9a-f]/i.test(s[i]))i++
    if(i===slash+1)return i+1
    return /[\n\r\t\f ]/.test(s[i])?i+1:i
  }
  function cssSource(s) {
    if(!s.includes("/*"))return s
    let out="",start=0
    for(let i=0;i<s.length;i++){
      if(s[i]==="\\"){i=escapeEnd(s,i)-1;continue}
      if(s[i]==="'"||s[i]==='"'){i=cssEnd(s,i)-1;continue}
      if(s[i]!=="/"||s[i+1]!=="*")continue
      out+=s.slice(start,i)
      const end=s.indexOf("*/",i+2)
      if(end<0)return out
      start=end+2
      i=start-1
    }
    return out+s.slice(start)
  }
  function cssParts(s,chain=false) {
    const parts=[]
    let start=0
    const push=i=>{
      const value=s.slice(start,i).trim()
      if(value)parts.push(value)
      else if(!chain)throw Error("Expected CSS selector or argument")
    }
    for(let i=0;i<s.length;i++){
      const c=s[i]
      if(c==="\\"){i=escapeEnd(s,i)-1;continue}
      if(c==="["||c==="("||c==="'"||c==='"'){i=cssEnd(s,i)-1;continue}
      if(chain?/[>~+\s]/.test(c):c===","){
        push(i)
        if(chain && !/\s/.test(c))parts.push(c)
        start=i+1
      }
    }
    push(s.length)
    return parts
  }
  function cssString(raw) {
    const quote=raw?.[0]
    if(!raw || (quote!=='"' && quote!=="'") || cssEnd(raw,0)!==raw.length)
      throw Error("Expected a quoted CSS text argument")
    return raw.slice(1,-1).replace(/\\([0-9a-f]{1,6}\s?|.)/gi,(_,escape)=>{
      if(!/^[0-9a-f]/i.test(escape))return escape
      const code=parseInt(escape,16)
      return String.fromCodePoint(code>0 && code<=0x10ffff?code:0xfffd)
    })
  }
  // Score a candidate by the gap in the requested direction, plus
  // any overhang outside the anchor on the other axis. A near query
  // measures the horizontal and vertical gaps between rectangles.
  function distance(name,a,b) {
    const x=Math.max(0,a.left-b.right,b.left-a.right)
    const y=Math.max(0,a.top-b.bottom,b.top-a.bottom)
    if(name==="near")return x+y
    const horizontal=name==="right-of"||name==="left-of"
    const gap=name==="right-of"?a.left-b.right:name==="left-of"?b.left-a.right:
      name==="below"?a.top-b.bottom:b.top-a.bottom
    if(gap<0)return Infinity
    return gap+(horizontal?Math.max(0,b.top-a.top)+Math.max(0,a.bottom-b.bottom):
        Math.max(0,b.left-a.left)+Math.max(0,a.right-b.right))
  }
  function css(root,source,light=false,depth=0,scope=root.nodeType===9?root.documentElement:root) {
    if(depth>32)throw Error("Nested CSS selector too deep")
    const scores=new Map(),hits=new Set()
    const custom=/^:(scope|visible|light|has-text|text-is|text-matches|text|has|is|where|not|nth-match|near|below|above|left-of|right-of)(?![\w-])/i
    function test(name,body,area) {
      const nested=(selector,local=light)=>css(area,selector,local,depth+1,scope)
      if(name==="scope" && body===undefined)return el=>el===scope
      if(name==="visible" && body===undefined)return visible
      if(!body)throw Error("Expected arguments for :"+name)
      if(name==="has")return el=>css(el,body,light,depth+1).length>0
      if(["is","where","not","light"].includes(name)){
        const nodes=new Set(nested(body,light || name==="light"))
        const check=el=>nodes.has(el)!==(name==="not")
        // A bare :is() or :where() takes its candidate list directly
        // from the nested selector, including an explicit :scope.
        if(name!=="not")check.candidates=nodes
        return check
      }
      const args=cssParts(body)
      if(name==="text-matches"){
        if(args.length!==1 && args.length!==2)throw Error("Expected text pattern and optional flags")
        return textPredicate({regex:cssString(args[0]),flags:args.length===2?cssString(args[1]):""})
      }
      if(["text","text-is","has-text"].includes(name)){
        if(args.length!==1)throw Error("Expected one text argument")
        return textPredicate(cssString(args[0]),name==="text-is",name==="text-is",name==="has-text")
      }
      if(name==="nth-match"){
        const index=Number(args.pop())
        if(!Number.isInteger(index)||index<1||!args.length)throw Error("Expected a selector and a positive index")
        const target=nested(args.join(","))[index-1]
        return el=>el===target
      }
      if(!["above","below","left-of","right-of","near"].includes(name))throw Error("Invalid CSS pseudo-class")
      let limit=name==="near"?50:Infinity
      if(args.length>1 && /^\d+(\.\d+)?$/.test(args.at(-1)))limit=Number(args.pop())
      const anchors=nested(args.join(",")).map(node=>[node,node.getBoundingClientRect()])
      return el=>{
        const rect=el.getBoundingClientRect()
        let best=Infinity
        for(const [node,box] of anchors)if(node!==el)best=Math.min(best,distance(name,rect,box))
        if(!Number.isFinite(best)||best>limit)return false
        scores.set(el,best)
        return true
      }
    }
    function compound(token) {
      const predicates=[]
      let base="",scoped=false
      for(let i=0;i<token.length;){
        const c=token[i]
        if(c==="["||c==="("||c==="\\"){
          const end=c==="\\"?escapeEnd(token,i):cssEnd(token,i)
          base+=token.slice(i,end)
          i=end
          continue
        }
        const special=c===":" && custom.exec(token.slice(i))
        if(!special){base+=c;i++;continue}
        const name=special[1].toLowerCase()
        i+=special[0].length
        let body
        if(token[i]==="("){
          const end=cssEnd(token,i)
          body=token.slice(i+1,end-1).trim()
          i=end
        }
        if(name==="scope")scoped=true
        predicates.push({name,body})
      }
      // Invalid CSS must fail even if the query scope has no children.
      if(base)document.documentElement.matches(base)
      return {scoped,prepare(area){
        const checks=predicates.map(p=>test(p.name,p.body,area))
        if(!base)this.candidates=checks[0]?.candidates
        this.match=el=>(!base||el.matches(base))&&checks.every(check=>check(el))
      }}
    }
    const branches=cssParts(source)
    if(!branches.length)throw Error("Expected CSS selector")
    for(const branch of branches){
      const tokens=cssParts(branch,true)
      const sequence=[]
      let op
      for(const token of tokens){
        if(/[+~>]/.test(token) && token.length===1){
          if(op)throw Error("Unexpected CSS combinator")
          if(!sequence.length)sequence.push(compound(":scope"))
          op=token
        }else{
          sequence.push({...compound(token),op})
          op=undefined
        }
      }
      if(op || !sequence.length || sequence.length>256)throw Error("Invalid CSS selector chain")
      // Traverse ancestors right to left. A root element is outside
      // its own search results unless :scope was explicitly requested.
      // Memoize intermediate matches for sibling and descendant chains.
      const cache=sequence.map(()=>new WeakMap())
      function accepts(el,index) {
        if(!el)return false
        const step=sequence[index]
        if(el===area && !step.scoped && !step.candidates?.has(el))return false
        const memo=cache[index]
        if(memo.has(el))return memo.get(el)
        let ok=step.match(el)
        if(ok && index){
          ok=false
          const sibling=step.op==="+"||step.op==="~"
          for(let next=el;next;){
            next=sibling?next.previousElementSibling:light?next.parentElement:parent(next)
            if(!next)break
            if(accepts(next,index-1)){ok=true;break}
            if(next===area || step.op==="+" || step.op===">")break
          }
        }
        memo.set(el,ok)
        return ok
      }
      const outside=sequence.some(step=>step.scoped)
      // A sibling of :scope lives in the parent's search area. Use
      // that area for nested predicates on siblings while preserving
      // the identity of :scope. A :has() establishes its own scope.
      const area=outside && root===scope?(root.parentNode||root):root
      for(const step of sequence)step.prepare(area)
      const candidates=sequence.at(-1).candidates || all(area,light)
      if(outside && Array.isArray(candidates) && !candidates.includes(scope))candidates.unshift(scope)
      for(const el of candidates)if(accepts(el,sequence.length-1))hits.add(el)
    }
    const result=branches.length===1?Array.from(hits):union(hits)
    if(scores.size)result.sort((a,b)=>(scores.get(a)||0)-(scores.get(b)||0))
    return result
  }
  function query(root,step) {
    const {by,value:v,options:opt={}}=step
    if(by==="ariaTemplate"){
      // Retain node identities only for this atomic lookup. Text nodes
      // resolve to their owning element and never leave the renderer.
      const element=root.nodeType===9?root.documentElement:root
      if(!element)return []
      const match=__chAriaTemplate(v)
      const owners=new Map()
      const {tree}=collectAria(element,{onNode:(row,node)=>owners.set(row,node)},semantics)
      return match.targets(tree,element,owners)
    }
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
      if(node && step.held && !node.isConnected){
        // A detached handle remains a reference to the original node.
        // It can satisfy a hidden wait but must never redirect input.
        if(operation==="hidden" || operation==="detached" ||
           (options.action!=="wait-for" && (operation==="visible" || operation==="attached")))return []
        throw Error("Element is not attached to the DOM")
      }
      if (!node || !node.isConnected) throw new Error("Stale element reference")
      for(let p=node; p; p=parent(p))if(root===document ? p.ownerDocument===root : p!==node&&p===root)return [node]
      return []
    }
    if (by==="xpath") {
      // Absolute-looking XPath below an element is relative to that
      // element. It cannot jump back to the document root.
      const expr=root.nodeType!==9 && v.startsWith("/")?"."+v:v
      const result=document.evaluate(expr,root,null,XPathResult.ORDERED_NODE_SNAPSHOT_TYPE,null)
      return Array.from({length:result.snapshotLength},(_,i)=>result.snapshotItem(i)).filter(n=>n.nodeType===1)
    }
    if (by==="css") {
      // Let the native engine handle simple selectors. Combinators
      // can cross open shadow roots and need scoped ancestor matching.
      if(/[\s>+~,:]/.test(v))return css(root,cssSource(v),!!opt.light)
      return all(root,opt.light,v)
    }
    const elements=all(root,opt.light)
    switch (by) {
      case "role": {
        const kind=v.toLowerCase()
        for(const key of ["level","checked","pressed","selected","expanded"])
          if(opt[key]!==undefined && !stateRoles[key].has(kind))throw Error("Role "+kind+" does not support "+key)
        return elements.filter(el=>matchesRole(el,kind,opt))
      }
      case "text": {
        if(root.nodeType===1)elements.unshift(root)
        return elements.filter(textPredicate(v,opt.exact,opt.immediate))
      }
      case "label": return elements.filter(el=>matchesLabel(el,v,opt.exact))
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
          (v.hasText===undefined || match(elementText(el),v.hasText,false)) &&
          (v.hasNotText===undefined || !match(elementText(el),v.hasNotText,false)) &&
          (!v.has || resolve(v.has,el).length) && (!v.hasNot || !resolve(v.hasNot,el).length))
          break
        case "and": {const other=new Set(resolve(v,root)); selected=selected.filter(el=>other.has(el));break}
        case "or": selected=union(selected.concat(resolve(v,root)));break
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
    const field=control(el)
    const hint=[field.autocomplete,field.id,field.name,field.getAttribute("aria-label"),
      field.getAttribute("placeholder"),field.getAttribute("title"),
      idRefs(field,"aria-labelledby").map(el=>el.textContent).join(" "),
      Array.from(associatedLabels(field),el=>el.textContent).join(" ")].join(" ")
    return field.type==="password" || /pass(word|code)?|token|cc-|one-time|secret|otp|cvc|cvv|密码|验证码/i.test(hint)
  }
  const semantics={query,label,associatedLabels,role,computedRole,level,visible,exposed,disabled,tidy,sensitive,children,pseudo,namedByContent,stateRoles,ariaState}
  if (operation==="semantics") return semantics
  // The console and picker may keep this callback for the life
  // of a document. Release text and visibility caches after each use.
  if (operation==="normalizer") return node=>{
    try{return normalized(node)}
    finally{textNodes.clear();hiddenBranches=new WeakMap()}
  }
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
      const box=document.createElement("x-pw-highlight")
      box.setAttribute("data-cyberhand-highlight","")
      box.setAttribute("aria-hidden","true")
      box.style.cssText="outline:3px solid #ec5a24;background:#ffad3722"
      if(typeof options.style==="string")box.style.cssText+=";"+options.style
      else for(const [key,value] of Object.entries(options.style??{})){
        const css=key.replace(/[A-Z]/g,c=>"-"+c.toLowerCase())
        box.style.setProperty(css,String(value))
      }
      Object.assign(box.style,{position:"fixed",pointerEvents:"none",zIndex:2147483647})
      if(options.debugLabel){
        // The caption is a text node even when it contains a selector
        // derived from a page-supplied accessible name.
        const caption=document.createElement("span")
        caption.style.cssText="position:absolute;top:100%;left:0;white-space:pre;background:#172033;color:white;font:12px monospace;padding:4px;border-radius:3px;max-width:80vw;overflow:hidden"
        caption.textContent=options.debugLabel
        box.append(caption)
      }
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
    attached:()=>true,detached:()=>false,
    visible,hidden:node=>!visible(node),enabled:node=>!disabled(control(node)),
    disabled:node=>disabled(control(node)),editable:node=>editable(control(node)),checked,
    focused:node=>node.getRootNode().activeElement===node,
    // A transparent or visibility:hidden control still occupies space.
    "bounding-box":node=>node.getClientRects().length?rect(node):null,
    "text-content":node=>node.textContent,"inner-text":node=>node.innerText,
    "inner-html":node=>node.innerHTML,"outer-html":node=>node.outerHTML,
    attribute:node=>node.getAttribute(options.name),
    css:node=>getComputedStyle(node,options.pseudo||null).getPropertyValue(options.name),
    "input-value":node=>{
      const field=control(node)
      if(!field.matches("input, textarea, select"))throw Error("Expected an input, textarea or select")
      return field.value
    },
    // Resolve all requested texts against this same list, including
    // custom widgets and open shadow trees. Extra rows are allowed.
    "visible-items":node=>visible(node) && options.items.every(value=>
      query(node,{by:"text",value}).some(visible)),
    "accessible-name":node=>label(node),"accessible-description":node=>description(node),
    "accessible-error":errorMessage,role,
    class:node=>node.getAttribute("class")||"",
    text:node=>options.inner?node.innerText:elementText(node),
    empty:node=>["INPUT","TEXTAREA"].includes(node.tagName)?!node.value:!tidy(node.textContent),
    values:node=>{
      const field=control(node)
      if(field.localName!=="select"||!field.multiple)throw Error("Expected a multiple select")
      return Array.from(field.selectedOptions,option=>option.value)
    },
    "check-state":node=>{
      const field=control(node)
      const value=checked(field)
      if(field.matches('input[type="checkbox"],input[type="radio"]'))return field.indeterminate?"mixed":value
      return field.getAttribute("aria-checked")?.toLowerCase()==="mixed"?"mixed":value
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
  // A paragraph inside a rich text editor owns its range, but
  // keyboard focus belongs to the outer editing host. Focus first so
  // a focus handler cannot collapse a range that we are about to fill.
  function editingHost(node){
    while(node.isContentEditable && node.parentElement?.isContentEditable)node=node.parentElement
    return node
  }
  function selectContent(node){
    const host=editingHost(node)
    host.focus()
    if(node.matches("input,textarea"))node.select()
    else {
      const range=document.createRange()
      range.selectNodeContents(node)
      const selection=getSelection()
      selection.removeAllRanges()
      selection.addRange(range)
    }
    return host
  }
  if(Object.prototype.hasOwnProperty.call(reads,operation))return reads[operation](el)
  switch (operation) {
    case "node": return options.action==="handle-node" && options.state==="visible" && !visible(el)?null:el
    case "scroll":
    case "stable": return new Promise((resolve,reject)=>{
      // A headless view can report a visible document while suppressing
      // animation callbacks. In that case force two separate layout reads.
      // Cancel the unused callback so retries cannot accumulate listeners.
      function sample(read){
        const id=requestAnimationFrame(()=>{clearTimeout(timer);read()})
        const timer=setTimeout(()=>{cancelAnimationFrame(id);read()},64)
      }
      sample(()=>{
        const first=rect(el)
        sample(()=>{
          if(!el.isConnected){
            if(operation==="scroll")return resolve(null)
            return reject(Error("Element is not attached to the DOM"))
          }
          const second=rect(el)
          const stable=Object.keys(first).every(key=>first[key]===second[key])
          // Return the sampled element itself for native scrolling. A
          // second lookup could scroll a newly inserted replacement.
          resolve(operation==="scroll"?(stable?el:null):stable)
        })
      })
    })
    case "debug-input": return true
    case "file-input": {
      const input=control(el)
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
      const field=editingHost(control(el))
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
    case "select-text": {
      if(!options.force && !visible(el))return {retry:"Element is not visible"}
      selectContent(control(el))
      return true
    }
    case "dispatch": {
      // Select constructors by the event's DOM interface. A supplied
      // name is never used to look up an arbitrary global constructor.
      const type=options.type
      const init={bubbles:true,cancelable:true,composed:true,...options.init}
      let C=Object.hasOwn(init,"detail")?CustomEvent:Event
      if(/^(?:mouse(?:down|enter|leave|move|out|over|up|wheel)|click|auxclick|dblclick|contextmenu)$/.test(type))C=MouseEvent
      else if(/^(?:key(?:down|press|up)|textInput)$/.test(type))C=KeyboardEvent
      else if(/^(?:pointer(?:down|enter|leave|move|out|over|up|rawupdate|cancel)|(?:got|lost)pointercapture)$/.test(type))C=PointerEvent
      else if(/^(?:drag(?:start|enter|leave|over|end|exit)?|drop)$/.test(type))C=DragEvent
      else if(/^(?:focus|blur|focusin|focusout)$/.test(type))C=FocusEvent
      else if(type==="wheel")C=WheelEvent
      else if(type==="beforeinput"||type==="input")C=InputEvent
      else if(/^composition(?:start|update|end)$/.test(type))C=CompositionEvent
      else if(/^touch(?:start|move|end|cancel)$/.test(type)){
        if(!window.TouchEvent)throw Error("Touch events require a touch-enabled browser context")
        C=TouchEvent
        // Prefer the standard constructor. Firefox also has the legacy
        // document factory, but interprets its coordinates differently.
        // WebKit can expose Touch without a constructible interface.
        let legacy=false
        for(const key of ["touches","changedTouches","targetTouches"]){
          if(!Array.isArray(init[key]))continue
          const points=init[key].map(point=>{
            if(typeof Touch!=="undefined" && point instanceof Touch)return point
            const target=point.target??el
            if(!legacy){
              try{return new Touch({...point,target})}
              catch(error){
                if(!document.createTouch)throw error
                legacy=true
              }
            }
            const x=point.pageX??((point.clientX??0)+scrollX)
            const y=point.pageY??((point.clientY??0)+scrollY)
            return document.createTouch(window,target,point.identifier,x,y,point.screenX,point.screenY,
              point.radiusX,point.radiusY,point.rotationAngle,point.force)
          })
          init[key]=legacy?document.createTouchList(...points):points
        }
      }else if(type==="devicemotion"||type==="deviceorientation"||type==="deviceorientationabsolute"){
        const motion=type==="devicemotion"
        const name=motion?"DeviceMotionEvent":"DeviceOrientationEvent"
        let event
        try{event=motion?new DeviceMotionEvent(type,init):new DeviceOrientationEvent(type,init)}
        catch{
          // Older WebKit versions expose initialization on the event
          // itself even when the global interface is not constructible.
          event=document.createEvent(name)
          if(motion)event.initDeviceMotionEvent(type,init.bubbles,init.cancelable,
            init.acceleration,init.accelerationIncludingGravity,init.rotationRate,init.interval)
          else event.initDeviceOrientationEvent(type,init.bubbles,init.cancelable,
            init.alpha,init.beta,init.gamma,init.absolute)
        }
        return el.dispatchEvent(event)
      }
      return el.dispatchEvent(new C(type,init))
    }
    case "generate-locator": return normalized(el)
    case "describe-locator": return {steps:normalized(el),sensitive:sensitive(el)}
  }
  const field=control(el)
  // A satisfied state change is a read even when the control is hidden
  // or disabled. A selected radio cannot be cleared by clicking it.
  const change=operation==="check"||operation==="uncheck"
  if(change){
    const state=checked(field)
    if(state===(operation==="check"))return {checked:state}
    if(state && field.matches('input[type="radio"]'))
      throw Error("Cannot uncheck radio button. Select another radio button in the same group.")
  }
  if (!options.force && !visible(el)) return {retry:"Element is not visible"}
  if (!options.force && inert(field))return {retry:"Element is inert"}
  if (!options.force && !["hover","drop","drag"].includes(operation) && disabled(field))
    return {retry:"Element is disabled"}
  if (operation==="fill") {
    if(!field.matches("input,textarea") && !field.isContentEditable)
      throw Error("Expected an input, textarea or contenteditable element")
    if(!editable(field))return {retry:"Element is not editable"}
    if(field.localName==="input"){
      if(field.type==="number" && !Number.isFinite(Number(options.text.trim())))
        throw Error("Cannot type text into input[type=number]")
      if(["color","date","datetime-local","month","range","time","week"].includes(field.type)){
        field.focus()
        field.value=options.text.trim()
        field.dispatchEvent(new Event("input",{bubbles:true,composed:true}))
        field.dispatchEvent(new Event("change",{bubbles:true}))
        return {done:true}
      }
      if(!["text","search","url","password","email","tel","number"].includes(field.type))
        throw Error("Cannot fill input of type "+field.type)
    }
    const host=selectContent(field)
    requireFocus(host)
    if(!field.isConnected || !host.contains(field))throw Error("Editing target was detached")
    return {insert:true}
  }
  if (operation==="select") {
    if (field.localName!=="select") throw new Error("Expected a select element")
    // Walk in DOM order. A single-select takes the first matching
    // option, even if a later choice came first in the input. For a
    // multi-select, one node can satisfy several equivalent requests.
    const nodes=options.optionHandles
    const wanted=nodes?refs.slice(-nodes):Array.isArray(options.values)?options.values:[options.values]
    const pending=new Set(wanted),selected=[]
    for(const option of field.options){
      if(!pending.size)break
      const before=pending.size
      const label=tidy(option.label)
      const either=value=>value===option.value||tidy(value)===label
      for(const entry of pending){
        const match=nodes?entry===option:typeof entry==="string"?either(entry):
          (entry.valueOrLabel===undefined||either(entry.valueOrLabel)) &&
          (entry.value===undefined||entry.value===option.value) &&
          (entry.label===undefined||tidy(entry.label)===label) &&
          (entry.index===undefined||entry.index===option.index)
        if(match)pending.delete(entry)
      }
      if(pending.size===before)continue
      if(disabled(option))return {retry:"Waiting for option to be enabled"}
      selected.push(option)
      if(!field.multiple)break
    }
    if(pending.size && (field.multiple||!selected.length))return {retry:"Waiting for requested options"}
    field.selectedIndex=-1
    for(const option of selected)option.selected=true
    field.dispatchEvent(new Event("input",{bubbles:true,composed:true}))
    field.dispatchEvent(new Event("change",{bubbles:true}))
    return selected.map(o=>o.value)
  }
  // A real hit test precedes trusted browser input. Retrying after dispatch
  // could double-submit a form, so retries stop at this boundary.
  const align=options._align||"nearest"
  if(options.scroll!=="none" && (!options.position || options._align))
    el.scrollIntoView({block:align,inline:align,behavior:"instant"})
  // Inline text can be split across lines, leaving the center of its
  // bounding box in whitespace. A display:contents container only has
  // boxes for its children. Keep the original element as the hit target.
  const contents=getComputedStyle(el).display==="contents"
  let boxes
  if(contents){
    const range=document.createRange()
    range.selectNodeContents(el)
    boxes=range.getClientRects()
  }else boxes=el.getClientRects()
  const bounds=rect(el)
  if(!boxes.length && options.force)throw Error("Element is not visible")
  let x,y,r,intercepted=false
  for(const box of boxes){
    if(!box.width||!box.height)continue
    r=contents?{x:box.x,y:box.y,width:box.width,height:box.height}:bounds
    if(options.position){
      x=r.x+el.clientLeft+options.position.x
      y=r.y+el.clientTop+options.position.y
      if(x<0||y<0||x>=innerWidth||y>=innerHeight)break
    }else{
      const left=Math.max(box.left,0),top=Math.max(box.top,0)
      const right=Math.min(box.right,innerWidth),bottom=Math.min(box.bottom,innerHeight)
      if(right<=left||bottom<=top)continue
      x=(left+right)/2
      y=(top+bottom)/2
    }
    if(options.force)return {x,y,box:r}
    let hit=document.elementFromPoint(x,y)
    while(hit?.shadowRoot){
      const inner=hit.shadowRoot.elementFromPoint(x,y)
      if(!inner||inner===hit)break
      hit=inner
    }
    for(;hit&&hit!==el;hit=composedParent(hit)){}
    if(hit)return {x,y,box:r}
    intercepted=true
    if(options.position)break
  }
  return {retry:intercepted?"Another element intercepts pointer events":"Element is outside of the viewport",
    realign:true,reveal:contents||!!options.position}
}
