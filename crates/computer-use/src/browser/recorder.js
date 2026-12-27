// This runs in an isolated world. Do not expose recorder state to the
// document or consume synthetic events dispatched by application scripts.
key=>{
    const report=globalThis[key]
    if(!report || report.dispose)return
    const stop=new AbortController()
    Object.defineProperty(report,"dispose",{value:()=>{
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
        const test=el.getAttribute("data-testid")
        if(test && document.querySelectorAll('[data-testid="'+CSS.escape(test)+'"]').length===1)
            return ["test",test]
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
    function emit(el,action,value){
        report(JSON.stringify({target:locate(el),action,value}))
    }
    function handle(e){
        if(!e.isTrusted)return
        const source=e.composedPath().find(n=>n instanceof Element)
        if(!source)return
        const el=source.closest("button,a[href],input,select,textarea,[role=button],[contenteditable=true]")||source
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
            else emit(el,e.detail===2?"dblclick":"click",e.button===1?"middle":e.button===2?"right":"left")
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
            const hint=[el.autocomplete,el.id,el.name,el.getAttribute("aria-label")].join(" ")
            const secret=el.type==="password" || /pass(word|code)?|token|cc-|one-time|secret|otp|cvc|cvv|密码|验证码/i.test(hint)
            if(secret)emit(el,"secret")
            else emit(el,"fill",el.isContentEditable?el.innerText:el.value)
        }
    }
    for(const type of ["click","auxclick","keydown","input","change"])
        addEventListener(type,handle,{capture:true,signal:stop.signal})
}
