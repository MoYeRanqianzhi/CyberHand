// The isolated world owns the overlay. It has no callable bridge into
// the host, cannot receive input, and removes itself even if the action
// is cancelled. Captions never contain field values or script arguments.
function(p) {
    const overlays=globalThis.__chOverlays??=new Map()
    const decorations=globalThis.__chDecorations??=new Map()
    const pointers=globalThis.__chPointers??=new Map()
    const owner=p.owner??""
    if(p.kind==="release"||p.kind==="visible"||p.kind==="remove"){
        for(const [id,entry] of overlays){
            if(entry.owner!==owner)continue
            if(p.kind==="visible")entry.host.style.setProperty("visibility",p.visible?"visible":"hidden","important")
            else if(p.kind==="release"||id===p.id){
                clearTimeout(entry.timer)
                entry.host.remove()
                overlays.delete(id)
            }
        }
        if(p.kind==="release"){
            decorations.get(owner)?.remove()
            decorations.delete(owner)
            pointers.delete(owner)
        }
        return
    }
    if(p.kind!=="overlay"){
        decorations.get(owner)?.remove()
        decorations.delete(owner)
    }
    if(p.kind==="hide"){pointers.delete(owner);return}
    const host=document.createElement("div")
    host.setAttribute("aria-hidden","true")
    host.inert=true
    host.style.cssText="all:initial!important;position:fixed!important;inset:0!important;pointer-events:none!important;z-index:2147483647!important"
    const root=host.attachShadow({mode:"closed"})
    document.documentElement.appendChild(host)
    if(p.kind!=="overlay"){
        decorations.set(owner,host)
    }
    function make(css,text,style){
        const el=document.createElement("div")
        el.style.cssText="position:absolute;box-sizing:border-box;font-family:system-ui,sans-serif;"+css
        if(text)el.textContent=text
        // Parse a small set of visual properties on a detached node.
        // Never apply a declaration which can refer to external content.
        if(style){
            const probe=document.createElement("span")
            if(typeof style==="string")probe.style.cssText=style
            else for(const [key,val] of Object.entries(style)){
                if(typeof val==="string")probe.style.setProperty(key.replace(/[A-Z]/g,c=>"-"+c.toLowerCase()),val)
            }
            for(const name of ["width","height","color","background-color","border-radius","border-color","border-style",
                "border-width","outline","outline-offset","box-shadow","font-size","font-weight","padding","opacity"]){
                const value=probe.style.getPropertyValue(name)
                if(value && !/url|var\(|image|attr\(/i.test(value))el.style.setProperty(name,value)
            }
        }
        el.style.setProperty("pointer-events","none","important")
        root.append(el)
        return el
    }
    if(p.kind==="overlay"){
        if(overlays.size>=64){host.remove();throw new Error("Too many overlays")}
        // The template is inert. Rebuild text and formatting from a
        // small vocabulary. Never attach untrusted markup or copy URLs.
        const template=document.createElement("template")
        template.innerHTML=p.html
        const allowed=new Set(["div","span","p","b","i","em","strong","br","h1","h2","h3","small","pre","code","section","mark"])
        let count=0
        function copy(parent,input,depth){
            if(depth>32||++count>1024)return
            for(const child of input.childNodes){
                if(child.nodeType===3){parent.append(document.createTextNode(child.textContent));continue}
                if(!allowed.has(child.localName))continue
                const next=document.createElement(child.localName)
                const style=child.style
                for(const name of ["position","top","left","right","bottom","font-size","color","background-color","padding","margin","border-radius","font-weight","text-align","display","width","height","opacity","transform"]){
                    const v=style.getPropertyValue(name)
                    if(v&&!/var\(|url|image|attr\(/i.test(v))next.style.setProperty(name,v)
                }
                next.style.pointerEvents="none"
                parent.append(next)
                copy(next,child,depth+1)
            }
        }
        copy(root,template.content,0)
        const timer=p.duration==null?undefined:setTimeout(()=>{host.remove();overlays.delete(p.id)},p.duration)
        overlays.set(p.id,{owner,host,timer})
        return
    }
    // The timer for a previous caption must not retire its replacement.
    function expire(){
        host.remove()
        if(decorations.get(owner)===host)decorations.delete(owner)
    }
    if(p.kind==="chapter"){
        make("inset:0;background:#061120ba;backdrop-filter:blur(14px)")
        const panel=make("inset:0;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:3vh;padding:10%;color:white;text-align:center;overflow-wrap:anywhere")
        const title=make("position:static;font-size:clamp(18px,5vw,96px);line-height:1.12;font-weight:700",p.title)
        panel.append(title)
        if(p.description)panel.append(make("position:static;font-size:clamp(14px,2.2vw,44px);color:#d6e9ff",p.description))
        setTimeout(expire,p.duration)
        return
    }
    const move=p.cursor?800:0
    const style=p.decoration?.style||{}
    if(p.cursor){
        const start=pointers.get(owner)??[12,12]
        const pos=([x,y])=>"translate("+x+"px,"+y+"px)"
        const cursor=make("left:0;top:0;width:21px;height:27px;filter:drop-shadow(0 2px 3px #0009)")
        const outline="clip-path:polygon(0 0,96% 62%,55% 64%,75% 93%,54% 100%,34% 68%,0 94%);"
        cursor.append(make(outline+"inset:0;background:white"))
        cursor.append(make(outline+"inset:3px 4px 3px 2px;background:#172433"))
        cursor.style.transform=pos(p.point)
        cursor.animate([{transform:pos(start)},{transform:pos(p.point)}],{duration:move,easing:"cubic-bezier(.22,.68,.3,1)"})
        pointers.set(owner,p.point)
    }
    setTimeout(()=>{
        if(!host.isConnected)return
        if(p.decoration){
            const placement=p.decoration.position||"top-right"
            const vertical=placement.startsWith("bottom")?"bottom:16px":placement==="center"?"top:50%":"top:16px"
            const horizontal=placement.endsWith("right")?"right:16px":placement.endsWith("left")?"left:16px":"left:50%;transform:translateX(-50%)"
            const size=Number.isInteger(p.decoration.fontSize)?p.decoration.fontSize:16
            make(vertical+";"+horizontal+";font-size:"+size+"px;background:#172433eb;color:white;border-radius:8px;padding:9px 16px;box-shadow:0 2px 8px #0004",p.action,style.title)
            const r=p.bounds
            if(r)make("left:"+r.x+"px;top:"+r.y+"px;width:"+r.width+"px;height:"+r.height+"px;outline:3px solid #2cb8df;outline-offset:2px;border-radius:4px",null,style.highlight)
        }
        if(p.point){
            const dot=make("left:"+p.point[0]+"px;top:"+p.point[1]+"px;width:22px;height:22px;border:2px solid white;border-radius:50%;background:#db375bce;transform:translate(-50%,-50%)",null,style.point)
            dot.animate([{opacity:1},{opacity:.25}],{duration:400})
        }
    },move)
    setTimeout(expire,move+(p.decoration?.duration??500))
}
