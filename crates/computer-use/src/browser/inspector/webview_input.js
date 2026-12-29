// Stock Web Inspector has no device input domain. These page events
// are synthetic and cannot satisfy a site's isTrusted checks. Keep the
// dispatcher in the inspector object table, never on the page global.
// A document replacement drops the dispatcher and all held DOM nodes.
(frameMap=>{
    let previous,pressed,drag
    const flags=p=>({
        altKey:!!(p.modifiers&1),ctrlKey:!!(p.modifiers&2),
        metaKey:!!(p.modifiers&4),shiftKey:!!(p.modifiers&8),
        bubbles:true,composed:true,cancelable:true
    })
    function focused(){
        let node=document.activeElement||document.body
        while(node){
            const child=node.shadowRoot?.activeElement||node.contentDocument?.activeElement
            if(!child||child===node)break
            node=child
        }
        return node
    }
    function keyboard(kind,p){
        const node=focused()
        if(!node)throw Error("No focused document")
        const doc=node.ownerDocument,win=doc.defaultView
        const edit=(name,text)=>doc.execCommand(name,false,text)
        if(kind==="Input.insertText")return edit("insertText",p.text)
        const opts={...flags(p),view:win,key:p.key,code:p.code,location:p.location,repeat:!!p.autoRepeat}
        function key(name){
            const event=new win.KeyboardEvent(name,opts)
            for(const field of ["which","keyCode"])Object.defineProperty(event,field,{value:p.windowsVirtualKeyCode})
            return node.dispatchEvent(event)
        }
        if(p.type==="keyUp"){key("keyup");return true}
        if(!key("keydown"))return true
        if((opts.ctrlKey||opts.metaKey)&&p.code==="KeyA"){
            if(typeof node.select==="function")node.select()
            else edit("selectAll")
            return true
        }
        if(p.key==="Tab"){
            const nodes=Array.from(doc.querySelectorAll("input,textarea,select,button,a[href],[tabindex],[contenteditable]"))
                .filter(n=>n.tabIndex>=0&&!n.disabled&&n.getClientRects().length&&win.getComputedStyle(n).visibility==="visible")
            const next=(nodes.indexOf(node)+(opts.shiftKey?-1:1)+nodes.length)%nodes.length
            nodes[next]?.focus()
            return true
        }
        if(p.key==="Enter"){
            if(!key("keypress"))return true
            if(node.matches("button,a[href],input[type=submit],input[type=button]"))node.click()
            else if(node.matches("textarea,[contenteditable]"))edit("insertLineBreak")
            else if(node.form)node.form.requestSubmit()
            return true
        }
        if(p.key===" "&&node.matches("button,input[type=checkbox],input[type=radio]")){
            if(key("keypress"))node.click()
            return true
        }
        if(p.key==="Backspace"||p.key==="Delete")edit(p.key==="Delete"?"forwardDelete":"delete")
        else if(/^(Arrow(Left|Right|Up|Down)|Home|End)$/.test(p.key)){
            const backward=["ArrowLeft","ArrowUp","Home"].includes(p.key)
            const unit=p.key==="Home"||p.key==="End"?"lineboundary":p.key==="ArrowUp"||p.key==="ArrowDown"?"line":"character"
            win.getSelection()?.modify(opts.shiftKey?"extend":"move",backward?"backward":"forward",unit)
        }
        else if(p.text&&key("keypress"))edit("insertText",p.text)
        return true
    }

    // Resolve the hit on every transition. A handler can replace its
    // own target or move an overlay before the next command arrives.
    function hit(x,y){
        let root=document,node
        for(let depth=0;depth<64;depth++){
            const next=root.elementFromPoint(x,y)
            if(!next||next===node)break
            node=next
            if(node.shadowRoot){root=node.shadowRoot;continue}
            if(node.contentDocument){
                // The inspector receives a point in the parent viewport.
                // Invert the same projection used to select this frame.
                const {map,visible}=frameMap.call(node)
                if(!visible)break
                const [a,b,c,d,e,f,g,h,i]=map
                const ax=a-x*g,bx=b-y*g,ay=c-x*h,by=d-y*h
                const dx=x*i-e,dy=y*i-f,det=ax*by-ay*bx
                if(!det)break
                const u=(dx*by-dy*ay)/det,v=(ax*dy-bx*dx)/det
                if(!(g*u+h*v+i>0) || u<0 || v<0)break
                x=u
                y=v
                root=node.contentDocument
                continue
            }
            break
        }
        return {node,x,y}
    }
    function pointer(p,touch){
        const {node,x,y}=hit(p.x,p.y)
        if(!node){if(p.type==="mouseReleased")pressed=drag=undefined;return}
        const win=node.ownerDocument.defaultView
        const button=["left","middle","right","back","forward"].indexOf(p.button)
        const options={...flags(p),view:win,clientX:x,clientY:y,button:Math.max(button,0),buttons:p.buttons||0,detail:p.clickCount||0}
        function send(name,target=node,extra={}){
            const Constructor=name.startsWith("pointer")?win.PointerEvent:name.startsWith("drag")||name==="drop"?win.DragEvent:win.MouseEvent
            if(!Constructor)return true
            return target.dispatchEvent(new Constructor(name,{...options,pointerId:1,isPrimary:true,pointerType:touch?"touch":"mouse",...extra}))
        }
        if(p.type==="mouseWheel"){
            const opts={...options,deltaX:p.deltaX,deltaY:p.deltaY}
            if(node.dispatchEvent(new win.WheelEvent("wheel",opts))){
                let box=node
                while(box&&box!==win.document.scrollingElement){
                    if((p.deltaY&&box.scrollHeight>box.clientHeight)||(p.deltaX&&box.scrollWidth>box.clientWidth))break
                    box=box.parentElement
                }
                const scroller=box||win
                scroller.scrollBy(p.deltaX,p.deltaY)
            }
            return
        }
        if(node!==previous){
            if(previous?.isConnected&&previous.ownerDocument===node.ownerDocument){
                for(const name of ["pointerout","mouseout","pointerleave","mouseleave"])send(name,previous,{relatedTarget:node,bubbles:!name.endsWith("leave")})
            }
            for(const name of ["pointerover","mouseover","pointerenter","mouseenter"])send(name,node,{bubbles:!name.endsWith("enter")})
            previous=node
        }
        if(p.type==="mouseMoved"){
            send("pointermove")
            send("mousemove")
            if(pressed?.draggable&&pressed.isConnected&&p.buttons&1&&win.DataTransfer){
                if(!drag){
                    const dataTransfer=new win.DataTransfer()
                    if(send("dragstart",pressed,{dataTransfer}))drag=dataTransfer
                }
                if(drag){send("dragenter",node,{dataTransfer:drag});send("dragover",node,{dataTransfer:drag})}
            }
            return
        }
        if(p.type==="mousePressed"||touch){
            pressed=node
            if(send("pointerdown")&&send("mousedown")){
                const focus=node.closest("button,input,textarea,select,a[href],[tabindex],[contenteditable]")
                focus?.focus({preventScroll:true})
            }
            if(!touch)return
        }
        const start=pressed
        pressed=undefined
        send("pointerup")
        send("mouseup")
        if(drag){
            send("drop",node,{dataTransfer:drag})
            if(start?.isConnected)send("dragend",start,{dataTransfer:drag})
            drag=undefined
        }else if(start===node&&node.isConnected&&!node.disabled){
            if(button>0){
                send("auxclick")
                if(button===2)send("contextmenu")
            }else{
                send("click")
                if(p.clickCount===2)send("dblclick")
            }
        }
    }
    return function(kind,p){
        if(kind==="Input.dispatchMouseEvent"||kind==="Input.dispatchTapEvent"){
            pointer(p,kind==="Input.dispatchTapEvent")
            return true
        }
        return keyboard(kind,p)
    }
})
