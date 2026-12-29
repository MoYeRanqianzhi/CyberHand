// This runs in an isolated world. Do not expose recorder state to the
// document or consume synthetic events dispatched by application scripts.
(key,{sensitive,...query},attribute,inspect=false,autoExpect=false)=>{
    // The plain recorder only needs input classification. A channel
    // feed additionally requests semantic node metadata for each event.
    const semantics=attribute===undefined?null:query
    attribute??="data-testid"
    const report=globalThis[key]
    if(!report || report.dispose)return
    const stop=new AbortController()
    let outline
    Object.defineProperty(report,"dispose",{value:()=>{
        observer.disconnect()
        outline?.remove()
        stop.abort()
        report.close?.()
        delete globalThis[key]
    }})
    function css(el){
        const parts=[]
        while(el && el.nodeType===1){
            const root=el.getRootNode()
            if(el.id && root.querySelectorAll("#"+CSS.escape(el.id)).length===1){
                parts.unshift("#"+CSS.escape(el.id))
                if(!root.host)break
                parts.unshift(" ")
                el=root.host
                continue
            }
            let step=CSS.escape(el.localName)
            const siblings=Array.from(el.parentNode?.children||[]).filter(e=>e.localName===el.localName)
            if(siblings.length>1)step+=":nth-of-type("+(siblings.indexOf(el)+1)+")"
            parts.unshift(step)
            if(el.parentElement){parts.unshift(" > ");el=el.parentElement}
            else if(root.host){parts.unshift(" ");el=root.host}
            else break
        }
        return parts.join("")
    }
    function locate(el){
        const test=el.getAttribute(attribute)
        if(test && document.querySelectorAll('['+CSS.escape(attribute)+'="'+CSS.escape(test)+'"]').length===1)
            return ["test",test]
        if(semantics && !el.isContentEditable && el.type!=="password"){
            const role=semantics.role(el)
            // Prefer a named role when it identifies exactly one target.
            // Ambiguous names fall back to a scoped CSS locator.
            if(["button","link","textbox","searchbox","checkbox","radio","combobox","spinbutton"].includes(role)){
                const name=semantics.label(el)
                if(name.length<=160 && Array.from(document.querySelectorAll(el.localName+', [role]'))
                    .filter(node=>semantics.role(node)===role && (!name||semantics.label(node)===name)).length===1)
                    return [role,name]
            }
        }
        const name=el.getAttribute("aria-label")
        if(name && document.querySelectorAll('[aria-label="'+CSS.escape(name)+'"]').length===1)
            return ["label",name]
        const text=el.textContent?.trim().replace(/\s+/g," ")
        if((el.localName==="button" || el.localName==="a" && el.hasAttribute("href")) &&
            text && text.length<=100 && !el.hasAttribute("aria-labelledby") &&
            Array.from(document.querySelectorAll(el.localName)).filter(e=>e.textContent.trim().replace(/\s+/g," ")===text).length===1)
            return [el.localName==="a"?"link":"button",text]
        return ["css",css(el)]
    }
    // Identity is local to this registration and document. Never read
    // the field value a second time while constructing accessibility data.
    const refs=new WeakMap()
    let next=0
    function ref(el){
        if(!refs.has(el))refs.set(el,"e"+(++next))
        return refs.get(el)
    }
    function emit(el,action,value,event){
        const target=locate(el)
        if(!semantics){report(JSON.stringify({target,action,value}));return}
        ref(document.body||document.documentElement)
        const node={role:semantics.role(el),ref:ref(el)}
        if(el.type==="password")node.role="textbox"
        if(!el.isContentEditable && action!=="secret"){
            const name=semantics.label(el)
            if(name && name.length<=160)node.name=name
        }
        if(el.getRootNode().activeElement===el)node.active=true
        if(el.checked)node.checked=true
        if(action==="fill" && value)node.text=value
        const modifiers=event?(event.altKey?1:0)|(event.ctrlKey?2:0)|(event.metaKey?4:0)|(event.shiftKey?8:0):0
        report(JSON.stringify({target,action,value,node,modifiers}))
    }
    // A new visible control between two trusted actions can become a
    // replay assertion. Only take the bounded snapshots when requested.
    let before
    function visibleControls(){
        const found=new Set()
        const nodes=document.querySelectorAll("button,a[href],[role=button],[role=link],input:not([type=password]),select,textarea")
        for(let i=0;i<Math.min(nodes.length,512);i++){
            const el=nodes[i]
            if(semantics.visible(el) && !sensitive(el))found.add(el)
        }
        return found
    }
    function handle(e){
        if(!e.isTrusted)return
        const source=e.composedPath().find(n=>n instanceof Element)
        if(!source)return
        const el=source.closest("button,a[href],input,select,textarea,[role=button],[contenteditable=true]")||source
        if(inspect){
            // Inspecting must not activate a link, edit the selection
            // or emit input values. Keep picking across page changes.
            if(e.type==="mousemove"){
                const r=el.getBoundingClientRect()
                if(!outline){
                    outline=document.createElement("div")
                    outline.setAttribute("aria-hidden","true")
                    outline.style.cssText="all:initial!important;position:fixed!important;pointer-events:none!important;z-index:2147483647!important;outline:2px solid #067d71!important;background:rgba(6,125,113,.14)!important"
                }
                if(!outline.isConnected)document.documentElement?.appendChild(outline)
                for(const k of ["left","top","width","height"])outline.style.setProperty(k,r[k]+"px","important")
            }else if(e.type==="mouseout"){
                if(!e.relatedTarget)outline?.remove()
            }else{
                e.preventDefault()
                e.stopImmediatePropagation()
                if(e.type==="click" && e.button===0)emit(el,"pick")
            }
            return
        }
        if(autoExpect && (e.type==="click" || e.type==="keydown" || e.type==="input")){
            const current=visibleControls()
            if(before)for(const candidate of current){
                if(!before.has(candidate) && candidate!==el && semantics.label(candidate)){
                    emit(candidate,"expect")
                    break
                }
            }
            before=current
        }
        if(e.type==="keydown"){
            // Native select controls report the final option through
            // change. Replaying the arrows as well can skip an option.
            if(el.localName==="select" && e.key!=="Tab")return
            if(["Enter","Tab","Escape","ArrowUp","ArrowDown","ArrowLeft","ArrowRight","PageUp","PageDown","Home","End"].includes(e.key)){
                const keys=[]
                if(e.ctrlKey)keys.push("Control")
                if(e.metaKey)keys.push("Meta")
                if(e.altKey)keys.push("Alt")
                if(e.shiftKey)keys.push("Shift")
                emit(el,"press",[...keys,e.key].join("+"))
            }
        }else if(e.type==="click" || e.type==="auxclick"){
            if(!e.detail || el.localName==="select" || el.type==="file")return
            if(el.type==="checkbox"||el.type==="radio")emit(el,el.checked?"check":"uncheck")
            else emit(el,e.detail===2?"dblclick":"click",e.button===1?"middle":e.button===2?"right":"left",e)
        }else if(e.type==="input"||e.type==="change"){
            // A field edited before recording began can still emit a
            // trusted change on blur. Only input identifies a new edit.
            // Selects and file pickers commit on change instead.
            if(el.localName==="select"){
                if(e.type!=="change")return
                emit(el,"select",Array.from(el.selectedOptions,o=>o.value))
                return
            }
            if(el.type==="checkbox" || el.type==="radio")return
            if(el.type==="file"){if(e.type==="change")emit(el,"files");return}
            if(e.type!=="input")return
            if(!el.isContentEditable && el.localName!=="input" && el.localName!=="textarea")return
            // Sensitive form values never leave the document, even as
            // intermediate input events while the user is still typing.
            if(sensitive(el))emit(el,"secret")
            else emit(el,"fill",el.isContentEditable?el.innerText:el.value)
        }
    }
    // document.open() removes window listeners while preserving this
    // document and its isolated world. Reattach on root replacement,
    // without polling or installing duplicate listeners on normal edits.
    function listen(){
        const types=inspect?["mousemove","mouseout","pointerdown","pointerup","mousedown","mouseup","click","auxclick","contextmenu"]:
            ["click","auxclick","keydown","input","change"]
        for(const type of types)addEventListener(type,handle,{capture:true,signal:stop.signal})
    }
    const observer=new MutationObserver(listen)
    observer.observe(document,{childList:true})
    listen()
}
