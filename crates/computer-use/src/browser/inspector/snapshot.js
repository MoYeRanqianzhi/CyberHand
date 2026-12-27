// Juggler and the WebKit inspector have no full accessibility tree
// command. Walk the composed DOM in the isolated world, using the same
// role and name calculations as locators. Bound both output and traversal.
function snapshot(semantics, boxes) {
  const {label,role,visible,disabled,tidy}=semantics
  const table=registry()
  const nodes=[]
  let budget=2<<20, visited=0, truncated=false
  const stack=[[document.documentElement,-1]]
  const seen=new Set()
  while(stack.length){
    const [node,parent]=stack.pop()
    if(!node || seen.has(node)) continue
    if(++visited>65536 || nodes.length>=16384 || budget<=0){truncated=true;break}
    seen.add(node)
    if(node.nodeType===3){
      const name=tidy(node.data).slice(0,4096)
      if(!name) continue
      nodes.push({role:"StaticText",name,parent,id:table.id(node)})
      budget-=name.length+32
      continue
    }
    if(node.nodeType!==1 || ["HEAD","SCRIPT","STYLE","NOSCRIPT","TEMPLATE"].includes(node.tagName) ||
       node.getAttribute("aria-hidden")==="true" || node.inert || getComputedStyle(node).display==="none")continue
    let index=parent
    const root=node===document.documentElement
    const kind=root?"RootWebArea":role(node)
    const shown=root || visible(node)
    if(shown){
      const states={}
      if(node.tabIndex>=0 || node.hasAttribute("tabindex"))states.focusable=true
      if(node===node.getRootNode().activeElement)states.focused=true
      if(disabled(node))states.disabled=true
      if(node.required)states.required=true
      if(node.readOnly)states.readonly=true
      if(kind==="heading")states.level=Number(node.getAttribute("aria-level")||node.localName[1]||2)
      if(kind==="checkbox"||kind==="radio")states.checked=node.indeterminate?"mixed":!!node.checked
      if(kind==="option")states.selected=!!node.selected
      for(const key of ["checked","pressed","selected","expanded","busy","required","readonly","invalid","disabled","multiselectable","modal"]){
        const value=node.getAttribute("aria-"+key)
        if(value!==null)states[key]=value==="true"?true:value==="false"?false:value
      }
      const named=node.hasAttribute("aria-label")||node.hasAttribute("aria-labelledby")||node.labels?.length
      const name=(root?document.title:named || states.focusable ||
        ["button","heading","option","link","img","textbox","checkbox","radio","searchbox","tab","switch","menuitem","treeitem"].includes(kind)
        ?label(node):node.title||"").slice(0,4096)
      const row={id:table.id(node),parent,role:kind,name,states}
      if(node.type!=="password" && ["INPUT","TEXTAREA","SELECT"].includes(node.tagName))row.value=String(node.value).slice(0,4096)
      if(boxes){
        const {x,y,width,height}=node.getBoundingClientRect()
        row.box=[x,y,width,height]
      }
      index=nodes.length
      nodes.push(row)
      budget-=name.length+(row.value?.length||0)+80
    }
    // Slotted children appear at their rendered position, never twice.
    const children=node.localName==="slot" ? node.assignedNodes({flatten:true}) : (node.shadowRoot||node).childNodes
    for(let i=children.length-1;i>=0;i--){
      if(stack.length>=65536){truncated=true;break}
      if(shown || children[i].nodeType!==3)stack.push([children[i],index])
    }
  }
  return {nodes,truncated}
}
