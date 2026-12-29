// This runs in an isolated world. Do not expose recorder state to the
// document or consume synthetic events dispatched by application scripts.
(key,semanticsSource,attribute,inspect=null,autoExpect=false,collectAria=null)=>{
    const {sensitive,query:matchSelector,...query}=semanticsSource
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
        // Verify the locator with the same shadow traversal, accessible
        // names and whitespace rules as replay. A single light-DOM match
        // can still belong to a different element than the one clicked.
        const only=(by,value,options)=>{
            const matches=matchSelector(document,{by,value,options})
            return matches.length===1 && matches[0]===el
        }
        const test=el.getAttribute(attribute)
        if(test && only("testId",test,{attribute}))return ["test",test]
        if(!el.isContentEditable && el.type!=="password"){
            const role=query.role(el)
            if(role==="button" || role==="link" ||
                semantics && ["textbox","searchbox","checkbox","radio","combobox","spinbutton"].includes(role)){
                const name=query.label(el)
                if(name.length<=160 && (name || semantics) &&
                    only("role",role,name?{name,exact:true}:{}))return [role,name]
            }
        }
        const name=el.getAttribute("aria-label")
        if(name && only("label",name,{exact:true}))return ["label",name]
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
        const modifiers=event?(event.altKey?1:0)|(event.ctrlKey?2:0)|(event.metaKey?4:0)|(event.shiftKey?8:0):0
        // Most targets use a fresh action point on replay. On a canvas the
        // pixel is the target, so preserve the padding-relative CSS offset.
        const position=action==="click" && el.localName==="canvas"?[Math.round(event.offsetX),Math.round(event.offsetY)]:undefined
        const count=action==="click"?Math.min(event.detail,64):undefined
        const data={target,action,value,modifiers,position,count}
        if(!semantics){report(JSON.stringify(data));return}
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
        report(JSON.stringify({...data,node}))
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
    // Browsers toggle native checkboxes before dispatching click and
    // undo that toggle when we preventDefault. Read the pre-click state
    // on pointer-down, including when the user clicks an associated label.
    const checkedBefore=new WeakMap()
    function field(el){
        return el.closest("label")?.control||el
    }
    function unavailable(){
        report(JSON.stringify({target:["css",""],action:"unavailable"}))
    }
    function pick(el){
        if(inspect==="pick" || inspect==="assertVisible")return emit(el,inspect)
        const target=inspect==="assertValue"?field(el):el
        if(sensitive(target) || target.type==="file" || target.type==="hidden")return unavailable()
        let value
        if(inspect==="assertValue"){
            if(target.type==="checkbox" || target.type==="radio"){
                if(!checkedBefore.has(target))return unavailable()
                value=checkedBefore.get(target)
                checkedBefore.delete(target)
            }else if(["input","select","textarea"].includes(target.localName)){
                value=target.value
            }else if(["true","false"].includes(target.getAttribute("aria-checked"))){
                value=target.getAttribute("aria-checked")==="true"
            }else return unavailable()
        }else if(inspect==="assertText"){
            if(target.matches("input,textarea,select") || target.querySelector("input,textarea,select,script,style"))return unavailable()
            value=query.tidy(target.textContent)
            if(!value)return unavailable()
        }else if(inspect==="assertSnapshot"){
            try{
                // Omit transient focus and link destinations. The latter
                // can contain query parameters or session-specific values.
                value=collectAria(target,{depth:24,onNode(item){
                    delete item.active
                    delete item.url
                }},semanticsSource).tree
                if(!value.length || JSON.stringify(value).length>24576)return unavailable()
            }catch{return unavailable()}
        }else return unavailable()
        if(typeof value==="string" && value.length>8192)return unavailable()
        emit(target,inspect,value)
    }
    function handle(e){
        if(!e.isTrusted)return
        const source=e.composedPath().find(n=>n instanceof Element)
        if(!source)return
        const el=source.closest("button,a[href],input,select,textarea,canvas,[role=button],[role=checkbox],[role=radio],[role=switch],[contenteditable=true]")||source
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
                if(e.type==="pointerdown" && inspect==="assertValue"){
                    const target=field(el)
                    if(target.type==="checkbox" || target.type==="radio")checkedBefore.set(target,target.checked)
                }
                if(e.type==="click" && e.button===0)pick(el)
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
            if(e.isComposing || e.key==="Process" || e.getModifierState?.("AltGraph"))return
            const editing=el.isContentEditable || el.localName==="input" || el.localName==="textarea"
            if(e.key==="Enter" && (el.isContentEditable || el.localName==="textarea"))return
            const printable=e.key.length===1
            if(printable){
                // Editing, IME and paste are recorded by the resulting
                // input event. Never export keystrokes typed into secrets.
                if(sensitive(el) || editing && !(e.altKey || e.ctrlKey || e.metaKey))return
                if((e.ctrlKey || e.metaKey) && e.key.toLowerCase()==="v")return
            }else{
                if(e.key==="Insert" && e.shiftKey || editing && ["Backspace","Delete"].includes(e.key))return
                if(!/^(Enter|Tab|Escape|Arrow(Up|Down|Left|Right)|PageUp|PageDown|Home|End|Backspace|Delete|Insert|F([1-9]|1[0-9]|2[0-4]))$/.test(e.key))return
            }
            emit(el,"press",e.key===" "?"Space":e.key,e)
        }else if(e.type==="click" || e.type==="auxclick"){
            if(!e.detail || el.localName==="select" || el.type==="file")return
            if(el.type==="checkbox"||el.type==="radio")emit(el,el.checked?"check":"uncheck")
            else emit(el,"click",e.button===1?"middle":e.button===2?"right":"left",e)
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
