// The inspector lives in an empty document with no opener. Rust holds
// the return value as a document-bound reference. Page content and code
// snippets enter the DOM only as text, never as HTML or executable code.
(initial)=>{
    document.title="CyberHand Inspector"
    const node=(tag,parent,label)=>{
        const element=document.createElement(tag)
        if(label)element.textContent=label
        parent.appendChild(element)
        return element
    }
    const policy=node("meta",document.head)
    policy.httpEquiv="Content-Security-Policy"
    policy.content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"
    node("style",document.head,`
        :root{color-scheme:light dark;--ink:#172b36;--muted:#4b606d;--line:#cfdae1;--card:#fff;--bg:#f3f6f8;--brand:#08625a}
        @media(prefers-color-scheme:dark){:root{--ink:#e9eff3;--muted:#afc1cc;--line:#354955;--card:#1a2932;--bg:#121e25;--brand:#0c7067}}
        *{box-sizing:border-box}
        body{margin:0 auto;padding:clamp(14px,4vw,36px);max-width:1100px;background:var(--bg);color:var(--ink);font:14px/1.5 system-ui,sans-serif}
        header,nav,footer{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
        h1,h2{font-size:16px;margin:0;font-weight:600}
        h1{font-size:20px;margin-right:auto}
        h2{margin-right:auto}
        button{cursor:pointer;border:1px solid var(--line);border-radius:7px;background:var(--card);color:var(--ink);font:inherit;font-weight:500;padding:6px 13px}
        button:hover:not(:disabled){border-color:currentColor}
        button[aria-pressed=true]{color:white;background:var(--brand);border-color:var(--brand)}
        button:disabled{opacity:.5;cursor:default}
        nav{margin-top:18px}
        section{margin:18px 0;background:var(--card);border:1px solid var(--line);border-radius:10px;padding:16px}
        pre{white-space:pre-wrap;overflow-wrap:anywhere;font:14px/1.65 ui-monospace,Consolas,monospace;margin:12px 0 0}
        #code{min-height:10em;max-height:49vh;overflow:auto;tab-size:4}
        pre:empty:before{content:attr(data-empty);font:14px/1.5 system-ui,sans-serif;color:var(--muted)}
        p,output{color:var(--muted);overflow-wrap:anywhere;white-space:pre-wrap}
        p{margin:10px 0}
        [role=alert]{color:light-dark(#a2320e,#ffb598)}
        footer{border-top:1px solid var(--line);padding-top:15px}
        output{flex:1 1 180px}
    `)
    const body=document.body
    const pending=[]
    let wake
    function send(action){
        if(wake){const notify=wake;wake=null;notify(action)}
        else if(pending.length<16)pending.push(action)
    }
    function button(parent,id,label,action=()=>send(id)){
        const b=node("button",parent,label)
        b.id=id
        b.addEventListener("click",e=>{if(e.isTrusted)action()})
        return b
    }
    const bar=node("header",body)
    node("h1",bar,"CyberHand Inspector")
    button(bar,"close","Close")
    const modes=node("nav",body)
    modes.setAttribute("aria-label","Input mode")
    const buttons=[button(modes,"recording","Record"),button(modes,"inspecting","Pick locator"),button(modes,"idle","Stop")]
    const checks=node("nav",body)
    checks.setAttribute("aria-label","Record an assertion")
    node("strong",checks,"Assert")
    for(const [mode,label] of [["assertingVisibility","Visible"],["assertingText","Text"],["assertingValue","Value or checked"],["assertingSnapshot","ARIA snapshot"]])
        buttons.push(button(checks,mode,label))
    const help=node("p",body)
    function pane(id,title,empty){
        const section=node("section",body)
        const head=node("header",section)
        node("h2",head,title)
        const pre=node("pre",section)
        pre.id=id
        pre.dataset.empty=empty
        const copy=button(head,"copy-"+id,"Copy",async()=>{
            const range=document.createRange()
            range.selectNodeContents(pre)
            const selection=getSelection()
            selection.removeAllRanges()
            selection.addRange(range)
            let copied=false
            try{copied=document.execCommand("copy")}catch{}
            if(!copied)try{await navigator.clipboard.writeText(pre.textContent);copied=true}catch{}
            copy.textContent=copied?"Copied":"Press Ctrl+C"
            setTimeout(()=>{copy.textContent="Copy"},1800)
        })
        return {head,copy,pre}
    }
    const locator=pane("locator","Locator","Pick a target in the inspected tab.")
    const code=pane("code","Actions","Choose Record and interact with a page in this context.")
    // A copy always uses the exact text on screen. The host formats
    // the program using the same template as the file export.
    let current=initial, full=false
    const toggle=button(code.head,"program","Full program",()=>{
        full=!full
        toggle.textContent=full?"Actions only":"Full program"
        toggle.setAttribute("aria-pressed",String(full))
        render(current)
        code.pre.scrollTop=0
    })
    button(code.head,"clear","Clear")
    const error=node("p",body)
    error.setAttribute("role","alert")
    const footer=node("footer",body)
    const status=node("output",footer)
    const pause=button(footer,"requestPause","Pause next")
    const step=button(footer,"next","Step")
    const resume=button(footer,"resume","Resume")
    function render(view){
        for(const b of buttons)b.setAttribute("aria-pressed",String(b.id===view.mode))
        help.textContent={recording:"Recording input across tabs in this context. Passwords use placeholders.",
            inspecting:"Click an element in the page to inspect it. The click will be intercepted.",
            idle:"Input recording stopped."}[view.mode]??"Click a target to add an assertion without activating it. Choose Record to resume normal input."
        locator.pre.textContent=view.locator
        locator.copy.disabled=!view.locator
        current=view
        const source=full?view.source:view.lines.join("\n")
        if(code.pre.textContent!==source){
            const atEnd=code.pre.scrollHeight-code.pre.scrollTop-code.pre.clientHeight<16
            code.pre.textContent=source
            if(atEnd)code.pre.scrollTop=code.pre.scrollHeight
        }
        code.copy.disabled=!source
        error.textContent=view.error||view.hint
        status.textContent=view.paused?"Paused · "+view.paused:view.armed?"Waiting for the next action":view.call||"Running"
        pause.disabled=Boolean(view.armed||view.paused)
        step.disabled=resume.disabled=!view.paused
    }
    render(initial)
    return {render,next:()=>pending.length?pending.shift():new Promise(resolve=>{wake=resolve})}
}
