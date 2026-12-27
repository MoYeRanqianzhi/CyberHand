// Only document input reaches the isolated picker. Programmatic clicks
// and dispatchEvent cannot select an element on the user's behalf.
return new Promise((resolve,reject)=>{
  const listeners=new AbortController()
  const overlay=document.createElement("div")
  overlay.setAttribute("data-cyberhand-picker","")
  overlay.setAttribute("aria-hidden","true")
  overlay.style.cssText="all:initial!important;position:fixed!important;inset:0!important;pointer-events:none!important;z-index:2147483647!important"
  const shadow=overlay.attachShadow({mode:"closed"})
  const box=document.createElement("div")
  box.style.cssText="position:absolute;display:none;outline:2px solid #2877fe;outline-offset:1px;background:rgba(48,125,251,.13);border-radius:3px;pointer-events:none"
  const hint=document.createElement("div")
  hint.style.cssText="position:absolute;left:50%;bottom:16px;transform:translateX(-50%);padding:7px 12px;font:13px system-ui,sans-serif;color:#fff;background:#172333;border-radius:7px;box-shadow:0 2px 10px #18294029;white-space:nowrap;pointer-events:none;max-width:90%;overflow:hidden;text-overflow:ellipsis"
  hint.textContent="CyberHand  ·  Select an element  ·  Esc to cancel"
  shadow.appendChild(box)
  if(window===window.top)shadow.appendChild(hint)
  // A new execution world can arrive before the HTML parser has
  // created the root. Never let a late DOMContentLoaded undo cancel.
  const attach=()=>document.documentElement?.appendChild(overlay)
  if(document.documentElement)attach()
  else document.addEventListener("DOMContentLoaded",attach,{once:true,signal:listeners.signal})
  let hovered
  const cleanup=()=>{
    listeners.abort()
    overlay.remove()
    delete globalThis[identifier]
  }
  const cancel=()=>{cleanup();resolve(false)}
  Object.defineProperty(globalThis,identifier,{value:cancel,configurable:true})
  // A cached history entry may become visible again with its old DOM.
  // Drop its input hooks now and let Rust follow the incoming world.
  window.addEventListener("pagehide",event=>{
    if(event.isTrusted){cleanup();resolve(null)}
  },{capture:true,signal:listeners.signal})
  function handle(event){
    if(!event.isTrusted)return
    if(event.type==="keydown" && event.key!=="Escape")return
    if(event.type==="mouseout"){
      if(!event.relatedTarget){hovered=undefined;box.style.display="none";hint.hidden=true}
      return
    }
    const element=event.composedPath().find(node=>node?.nodeType===1)
    if(event.type==="mousemove"){
      if(element){
        const r=element.getBoundingClientRect()
        Object.assign(box.style,{display:"block",left:r.left+"px",top:r.top+"px",
          width:r.width+"px",height:r.height+"px"})
        if(hovered!==element){
          hovered=element
          try{
            hint.textContent=__chLocatorText([],normalize(element))
            if(!hint.isConnected)shadow.appendChild(hint)
            hint.hidden=false
          }catch{hint.hidden=true}
        }
      }
      return
    }
    event.stopImmediatePropagation()
    event.preventDefault()
    if(event.type==="keydown")return cancel()
    if(!element || event.type!=="click" || event.button!==0)return
    cleanup()
    try{resolve(normalize(element))}catch(e){reject(e)}
  }
  for(const name of ["mousemove","mouseout","mousedown","mouseup","pointerdown","pointerup","click","auxclick","contextmenu","keydown"])
    window.addEventListener(name,handle,{capture:true,passive:false,signal:listeners.signal})
})
