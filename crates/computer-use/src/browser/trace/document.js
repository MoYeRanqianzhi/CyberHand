// Walk the actual light and open shadow trees in an isolated world.
// A renderer's flattened layout tree loses slot ownership and nested
// shadow boundaries. Only the protocol can supply frame-owner elements.
(budget,...owners) => {
    const frames=new Map(owners.map((node,i)=>[node,i]))
    const strings=[],index=new Map(),rows=[]
    let truncated=false
    function intern(text){
        if(index.has(text))return index.get(text)
        // Charge the worst-case JSON escape before transport. A shared
        // table avoids repeating attribute names and long class strings.
        const cost=text.length*6+4
        if(cost>budget){truncated=true;return -1}
        budget-=cost
        const id=strings.length
        index.set(text,id)
        strings.push(text)
        return id
    }
    // Each row starts with parent, tag and frame-owner index. A text
    // row uses -1 for its tag and a string index for the text instead.
    // Keeping the protocol flat avoids deep JSON from a hostile page.
    function row(parent,tag,value){
        if(rows.length>=32768||budget<48){truncated=true;return -1}
        budget-=32
        return rows.push([parent,tag,value])-1
    }
    function attr(i,name,value){
        budget-=16
        const key=intern(name),text=intern(value)
        if(key<0||text<0||budget<0)truncated=true
        else rows[i].push(key,text)
    }
    function text(parent,value){
        const id=intern(value)
        if(id>=0)row(parent,-1,id)
    }
    function css(sheet){
        // Cross-origin stylesheets can be unreadable. Leave their
        // archived network resources to the offline viewer.
        try{
            const parts=[]
            let bytes=0
            for(const rule of sheet.cssRules){
                const part=rule.cssText
                bytes+=part.length*6+6
                if(bytes>budget){truncated=true;return}
                parts.push(part)
            }
            return parts.join("\n")
        }catch{}
    }
    function children(parent,node,depth){
        for(let child=node.firstChild;child&&!truncated;child=child.nextSibling)
            visit(child,parent,depth+1)
        const scope=node===document.documentElement?document:node instanceof ShadowRoot?node:null
        for(const sheet of scope?.adoptedStyleSheets||[]){
            if(truncated)break
            if(sheet.disabled)continue
            const value=css(sheet)
            if(!value)continue
            const i=row(parent,intern("TEMPLATE"),-1)
            if(i>=0)attr(i,"__playwright_style_sheet_",value)
        }
    }
    function visit(n,parent,depth){
        if(depth>64){truncated=true;return}
        if(n.nodeType===3){text(parent,n.nodeValue);return}
        const shadow=n instanceof ShadowRoot
        if(!shadow&&n.nodeType!==1)return
        const name=shadow?"TEMPLATE":n.nodeName
        const tag=name.toUpperCase()
        if(["SCRIPT","NOSCRIPT","OBJECT","EMBED","BASE","META"].includes(tag))return
        const key=intern(name)
        if(key<0)return
        const i=row(parent,key,frames.get(n)??-1)
        if(i<0)return
        if(shadow){
            attr(i,"__playwright_shadow_root_","open")
            children(i,n,depth)
            return
        }
        for(const a of n.attributes){
            const k=a.name.toLowerCase()
            if(k.startsWith("on")||k.startsWith("__playwright_")||k.startsWith("shadowroot")||
               ["srcdoc","nonce","integrity","formaction","action"].includes(k))continue
            if(tag==="INPUT"&&(k==="value"||k==="checked"))continue
            if(tag==="TEXTAREA"&&k==="value"||tag==="OPTION"&&k==="selected")continue
            if((tag==="FRAME"||tag==="IFRAME")&&(k==="src"||k==="sandbox"))continue
            attr(i,a.name,a.value)
            if(truncated)return
        }
        // A default value may differ from what the user can see. Never
        // collect password, hidden or file values, even as attributes.
        if(tag==="INPUT"&&n instanceof HTMLInputElement){
            if(!["password","hidden","file"].includes(n.type))attr(i,"__playwright_value_",n.value)
            if(["checkbox","radio"].includes(n.type))attr(i,"__playwright_checked_",String(n.checked))
        }
        if(tag==="TEXTAREA"&&n instanceof HTMLTextAreaElement){
            attr(i,"__playwright_value_",n.value)
            return
        }
        if(tag==="OPTION"&&n instanceof HTMLOptionElement)attr(i,"__playwright_selected_",String(n.selected))
        if(tag==="IMG"&&n.currentSrc)attr(i,"__playwright_current_src__",n.currentSrc)
        if(tag==="DIALOG"&&n.open)attr(i,"__playwright_dialog_open_",n.matches(":modal")?"modal":"open")
        if(tag==="STYLE"&&n.sheet){
            const value=n.sheet.disabled?"":css(n.sheet)
            if(value!==undefined){text(i,value);return}
        }
        if(n.shadowRoot instanceof ShadowRoot)visit(n.shadowRoot,i,depth+1)
        children(i,n,depth)
    }
    const documentURL=intern(location.href)
    if(document.documentElement)visit(document.documentElement,-1,0)
    return {strings,rows,documentURL,truncated,remaining:Math.max(0,budget)}
}
