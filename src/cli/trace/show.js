// The trace is untrusted. Content goes into text nodes, or into a
// sandboxed iframe after reconstruction by the Rust snapshot renderer.
'use strict'
const $ = id => document.getElementById(id)
const el = (tag, value, style) => {
    const node=document.createElement(tag)
    if(value!=null)node.textContent=value
    if(style)node.className=style
    return node
}
const press = (node, on) => node.setAttribute('aria-pressed',String(on))
const json = data => typeof data==='string'?data:JSON.stringify(data,null,2)
const ms = n => n==null?'…':n>=1000?(n/1000).toFixed(2)+'s':Math.round(n*10)/10+'ms'
const empty = text => el('div',text,'empty')
function notice(text) {
    $('notice').hidden=!text
    $('notice').textContent=text||''
}
async function load(path, post, type='json', signal) {
    const r=await fetch(path,{signal,...(post!=null?{method:'POST',body:post}:{})})
    if(!r.ok)throw Error(await r.text())
    return r[type]()
}
function button(title,callback){
    const b=el('button',title)
    b.type='button'
    b.onclick=callback
    return b
}

let version=0,overview,action,selected=0,tab='Call',phase='before',rows=[],limit=0,failed=false
let stageRequest,infoRequest,detailRequest,picture,dimensions,filterTimer
const stage=$('stage'), details=$('details'), timeline=$('timeline'),main=document.querySelector('main')
const url=path=>version+'/'+path
const phases=['before','action','after']
const tabs=['Call','Log','Source','Console','Network','Errors','Attachments','Metadata']
for(const key of tabs){
    const b=button(key,()=>{
        tab=key
        $('filter').value=''
        drawDetails()
    })
    $('tabs').insertBefore(b,$('filter'))
}
for(const key of phases){
    const b=button(key[0].toUpperCase()+key.slice(1),()=>{phase=key;drawStage()})
    $('phase').append(b)
}
async function sync(state) {
    if(state.version<=version)return
    const previous=overview
    const data=state.loaded?await load(state.version+'/overview'):null
    if(state.version<=version)return
    version=state.version
    overview=data
    notice(state.error)
    main.hidden=timeline.hidden=$('info').hidden=!data
    $('welcome').hidden=!!data
    if(!data)return
    const s=data.summary
    const same=previous?.live && data.live && previous.label===data.label
    $('label').textContent=(data.live?'Live  /  ':'')+data.label
    document.title=data.label+' · CyberHand'
    $('info').replaceChildren()
    for(const [count,name] of [[s.actions.total,'actions'],[s.actions.failed,'failed'],[ms(s.metadata.duration),'duration'],[s.network.total,'requests'],[s.contexts,s.contexts===1?'context':'contexts'],[s.metadata.browser,''],[s.metadata.testTitle,'']]){
        if(count==null||count==='')continue
        const line=el('span',null,name==='failed'&&count?'bad':'cut')
        line.append(el('b',count),name)
        $('info').append(line)
    }
    if(!same){
        $('search').value=$('filter').value=''
        failed=false
        selected=s.actions.firstFailed?.ordinal||data.actions[0]?.ordinal||0
        tab='Call'
        phase='before'
        $('mode').value='dom'
    }
    filterActions()
    await select(rows.find(r=>r.ordinal===selected)||rows[0],same)
}
async function watch() {
    try{
        await sync(await load('status'))
        while(true)await sync(await load('watch/'+version,''))
    }catch(e){
        // A stale revision can disappear while a slow client fetches
        // its overview. Retry against the newly selected revision.
        if(!closed){
            notice(e.message)
            setTimeout(watch,1500)
        }
    }
}
let closed=false
async function openArchive(file){
    if(!file)return
    try{
        if(file.size>128*1024*1024)throw Error('Open large archives from the command line.')
        await sync(await load('open',file))
    }catch(e){notice(e.message)}
    $('file').value=''
}
const bundled=location.pathname.includes('/trace/')
$('open').hidden=bundled
$('choose').onclick=$('open').onclick=()=>$('file').click()
$('file').onchange=e=>openArchive(e.target.files[0])
document.ondragover=e=>e.preventDefault()
document.ondrop=e=>{e.preventDefault();if(!bundled)openArchive(e.dataTransfer.files[0])}
$('close').onclick=async()=>{
    closed=true
    try{await load('close','')}catch{}
    document.body.replaceChildren(empty('Viewer closed. You can close this tab.'))
}

// Incremental action rows keep large traces usable. Ordinals are stable
// across searches, pointer selections and keyboard navigation.
function filterActions(){
    press($('failed'),failed)
    const text=$('search').value.toLowerCase()
    rows=overview.actions.filter(a=>(!failed||a.status==='failed') && (a.title+' '+a.callId).toLowerCase().includes(text))
    limit=0
    $('list').replaceChildren()
    if(!rows.length)$('list').append(empty('No matching actions'))
    appendRows()
    drawTimeline()
}
function appendRows(){
    const end=Math.min(rows.length,limit+180)
    for(;limit<end;limit++){
        const a=rows[limit]
        const row=button('',()=>select(a))
        row.className=a.status==='failed'?'bad':''
        row.id='a'+a.ordinal
        row.title=a.title
        row.append(el('span',a.ordinal,'number'),el('span',null,'dot'),el('span',a.title,'cut'),el('small',ms(a.duration)))
        press(row,a.ordinal===selected)
        $('list').append(row)
    }
}
$('list').onscroll=()=>{
    const list=$('list')
    if(list.scrollTop+list.clientHeight>list.scrollHeight-200)appendRows()
}
$('search').oninput=filterActions
$('failed').onclick=()=>{failed=!failed;filterActions()}
document.addEventListener('keydown',e=>{
    if(!overview||/INPUT|SELECT|TEXTAREA/.test(e.target.tagName))return
    if(e.key==='/'){e.preventDefault();$('search').focus();return}
    if(e.key==='ArrowDown'||e.key==='ArrowUp'){
        e.preventDefault()
        const i=rows.findIndex(r=>r.ordinal===selected)
        const target=rows[i+(e.key==='ArrowDown'?1:-1)]
        if(target)select(target)
    }
})
function drawTimeline(){
    if(!overview)return
    const ratio=devicePixelRatio||1,w=timeline.clientWidth,h=timeline.clientHeight
    timeline.width=w*ratio;timeline.height=h*ratio
    const ctx=timeline.getContext('2d'),time=Math.max(overview.summary.metadata.duration,1)
    ctx.scale(ratio,ratio)
    ctx.font='11px system-ui'
    const count=Math.max(1,Math.floor(w/110))
    for(let i=0;i<count;i++){
        const x=i*w/count
        ctx.fillStyle='#e4eaf0';ctx.fillRect(x,8,1,h)
        ctx.fillStyle='#637488';ctx.fillText(ms(time*i/count),x+7,16)
    }
    for(const a of rows){
        const x=a.startTime/time*w,active=a.ordinal===selected
        ctx.fillStyle=active?'#163a58':a.status==='failed'?'#cc3848':'#51a99c'
        ctx.fillRect(x,active?20:26,Math.max(2,(a.duration||0)*w/time-1),h-(active?24:34))
    }
}
timeline.onclick=e=>{
    const t=e.offsetX/timeline.clientWidth*overview.summary.metadata.duration
    let best,score=Infinity
    for(const row of rows){
        const dist=Math.abs(t-row.startTime-(row.duration||0)/2)
        if(dist<score){score=dist;best=row}
    }
    if(best)select(best)
}
new ResizeObserver(drawTimeline).observe(timeline)
async function select(row,keep=false){
    infoRequest?.abort()
    infoRequest=new AbortController()
    const signal=infoRequest.signal
    if($('a'+selected))press($('a'+selected),false)
    selected=row?.ordinal||0
    action=null
    if(selected){
        const index=rows.indexOf(row)
        // Jumping into a very long trace should not require mounting
        // every preceding button. Start a window around the selection.
        if(index>=limit+500||!$('a'+selected)&&index<limit){
            limit=Math.max(0,index-80);$('list').replaceChildren()
            if(limit)$('list').append(button('Earlier actions',()=>select(rows[Math.max(0,index-150)])))
        }
        while(index>=limit)appendRows()
        const active=$('a'+selected)
        if(active){press(active,true);active.scrollIntoView({block:'nearest'})}
    }
    drawTimeline()
    try{
        if(selected){
            const data=await load(url('action/'+selected),null,'json',signal)
            if(signal.aborted)return
            action=data
        }
        $('url').title=$('url').textContent=action?.frameUrl||action?.title||'No action'
        const available=[...new Set([...(action?.phases||[]),...(action?.ariaPhases||[]),...(action?.screenPhases||[])])]
        const preferred=action?.point?'action':'before'
        if(!keep||!available.includes(phase))phase=available.includes(preferred)?preferred:available[0]||'before'
        for(const [i,b] of [...$('phase').children].entries())b.disabled=available.length>0&&!available.includes(phases[i])
        if(action && !action.phases.length && $('mode').value==='dom')$('mode').value=action.ariaPhases.length?'aria':'image'
        else if(action?.phases.length&&!keep&&$('mode').value==='image'&&!action.screenPhases.length)$('mode').value='dom'
        drawStage()
        drawDetails()
    }catch(e){if(!signal.aborted)notice(e.message)}
}
function fit(){
    const view=$('viewport')
    if(!view||!dimensions)return
    const {width,height}=dimensions
    const scale=Math.max(.01,Math.min((stage.clientWidth-24)/width,(stage.clientHeight-24)/height,1))
    Object.assign(view.style,{width:width+'px',height:height+'px',transform:'scale('+scale+')',
        left:(stage.clientWidth-width*scale)/2+'px',top:(stage.clientHeight-height*scale)/2+'px'})
}
new ResizeObserver(fit).observe(stage)
$('mode').onchange=drawStage
async function drawStage(){
    stageRequest?.abort()
    stageRequest=new AbortController()
    const signal=stageRequest.signal
    const mode=$('mode').value
    if(picture){URL.revokeObjectURL(picture);picture=null}
    stage.className=mode==='aria'?'':'live'
    stage.replaceChildren(empty(action?'Loading…':'Select an action'))
    for(const [i,b] of [...$('phase').children].entries())press(b,phase===phases[i])
    if(!action)return
    const path=url(mode+'/'+selected+'/'+phase)
    try{
        if(mode==='aria'){
            const data=await load(path,null,'json',signal)
            if(!signal.aborted)stage.replaceChildren(el('pre',json(data.result)))
            return
        }
        const viewport=el('div')
        viewport.id='viewport'
        let width=Number(action.viewport?.width),height=Number(action.viewport?.height)
        if(mode==='dom'){
            const doc=await load(path,null,'text',signal)
            if(signal.aborted)return
            const frame=el('iframe')
            frame.setAttribute('sandbox','')
            frame.title='Reconstructed page'
            frame.srcdoc=doc
            viewport.append(frame)
        }else{
            const blob=await load(path,null,'blob',signal)
            if(signal.aborted)return
            const image=el('img')
            image.alt='Recorded page'
            picture=URL.createObjectURL(blob)
            image.src=picture
            await image.decode()
            if(signal.aborted)return
            width=width||image.naturalWidth
            height=height||image.naturalHeight
            viewport.append(image)
        }
        dimensions={width:Math.min(16384,Math.max(1,width||1280)),height:Math.min(16384,Math.max(1,height||720))}
        const p=action.point
        if(phase==='action' && Number.isFinite(p?.x) && Number.isFinite(p?.y)){
            const dot=el('span')
            dot.id='point'
            dot.title='Input at '+p.x+', '+p.y
            dot.style.left=p.x+'px';dot.style.top=p.y+'px'
            viewport.append(dot)
        }
        stage.replaceChildren(viewport)
        fit()
    }catch(e){if(!signal.aborted)stage.replaceChildren(empty(e.message))}
}

function link(text,path,name){
    const node=el('a',text)
    node.href=url(path)
    node.download=name
    return node
}
function info(parent,title,data){
    if(data!=null)parent.append(el('h3',title),el('pre',json(data)))
}
function more(parent,rows,render){
    let i=0
    function append(){
        const end=Math.min(rows.length,i+200)
        for(;i<end;i++)parent.append(render(rows[i],i))
        if(i<rows.length){
            const next=button('Show more',()=>{next.remove();append()})
            parent.append(next)
        }
    }
    if(rows.length)append()
    else parent.append(empty('No entries'))
}
function source(frame,index,first,signal){
    const item=el('details'),header=el('summary',null,'entry')
    header.textContent=(frame.function?frame.function+'  ':'')+frame.file+':'+frame.line+':'+frame.column
    item.append(header)
    const path=url('source/'+selected+'/'+(index+1))
    item.ontoggle=async()=>{
        if(!item.open||item.childElementCount>1)return
        const code=el('pre','Loading…','source')
        item.append(code)
        try{
            const text=await load(path,null,'text',signal)
            if(signal.aborted)return
            const lines=text.split(/\r?\n/)
            const n=Math.max(1,Math.min(Number(frame.line)||1,lines.length))
            const start=Math.max(1,n-6),end=Math.min(lines.length,n+6)
            code.textContent=''
            for(let i=start;i<=end;i++){
                const line=String(i).padStart(5)+'   '+lines[i-1]+'\n'
                code.append(i===n?el('mark',line):line)
            }
            const expand=button('Full source',()=>{code.textContent=text;expand.remove()})
            item.append(expand)
            if(first)code.querySelector('mark')?.scrollIntoView({block:'center'})
        }catch(e){code.textContent=e.message}
    }
    item.open=first
    return item
}
function network(row,signal){
    const item=el('details')
    const summary=el('summary',null,'entry'+(row.failed?' bad':''))
    summary.append(el('b',row.status||'—'),el('span',row.method),el('span',row.url,'cut'),el('small',ms(row.duration)))
    item.append(summary)
    const path=url('request/'+row.ordinal)
    item.ontoggle=async()=>{
        if(!item.open||item.childElementCount>1)return
        const section=el('div','Loading…')
        item.append(section)
        try{
            const data=await load(path,null,'json',signal)
            if(signal.aborted)return
            section.textContent=''
            info(section,'URL',row.url)
            for(const kind of ['request','response']){
                const value=data[kind],body=value?.[kind==='request'?'postData':'content']
                info(section,kind==='request'?'Request headers':'Response headers',value?.headers)
                if(body&&(body.file||body.sha1||body._sha1||body._file||body.text!=null||body.base64!=null)){
                    section.append(link('Save '+kind+' body','body/'+row.ordinal+'/'+kind,kind+'.bin'))
                    if(body.preview!=null)info(section,body.truncated?'Body preview':'Body',body.preview)
                }
            }
            info(section,'Timing',data.timings)
            info(section,'Failure',row.failure)
        }catch(e){section.textContent=e.message}
    }
    return item
}
async function drawDetails(){
    detailRequest?.abort()
    detailRequest=new AbortController()
    const signal=detailRequest.signal
    for(const b of $('tabs').querySelectorAll('button'))press(b,b.textContent===tab)
    const view=el('div'),text=$('filter').value.toLowerCase()
    const match=value=>!text||json(value).toLowerCase().includes(text)
    const code=(label,value)=>{if(value!=null&&match([label,value]))info(view,label,value)}
    try{
        if(tab==='Metadata'){
            code('Summary',overview.summary)
            code('Contexts',overview.contexts)
            code('Coverage files',overview.coverage)
        }else if(tab==='Call'&&action){
            code('Error',action.error)
            code(action.title,action.timing)
            code('Parameters',action.params)
            code('Input',action.point)
            code('Target',action.box)
            code('Result',action.result)
            code('Annotations',action.annotations)
        }else if(tab==='Log'){
            more(view,(action?.log||[]).filter(match),row=>el('pre',row.message||json(row)))
        }else if(tab==='Source'){
            const frames=action?.stack||[]
            more(view,frames.filter(match),(frame,i)=>source(frame,frames.indexOf(frame),!i,signal))
        }else if(tab!=='Call'){
            const path=tab==='Network'?'requests':tab.toLowerCase()
            const entries=await load(url(path),null,'json',signal)
            if(signal.aborted)return
            const visible=entries.filter(match)
            if(tab==='Attachments')compareImages(view,visible,row=>url('attachment-image/'+row.ordinal))
            more(view,visible,row=>{
                if(tab==='Network')return network(row,signal)
                const item=el('div',null,'entry')
                if(tab==='Attachments'){
                    item.append(el('span',row.name),el('small',row.contentType),link('Download','attachment/'+row.ordinal,'attachment-'+row.ordinal+'.bin'))
                }else{
                    if(row.level==='error'||tab==='Errors')item.classList.add('bad')
                    item.append(el('b',row.level||row.type),el('pre',row.text||row.message||json(row)))
                    if(row.location)item.append(el('small',row.location))
                }
                const id=row.actionOrdinal||row.ordinal
                if(id && overview.actions[id-1])item.append(button('#'+id,()=>{
                    $('search').value='';failed=false;filterActions()
                    select(overview.actions[id-1])
                }))
                return item
            })
        }
        if(!view.childNodes.length)view.append(empty('No entries'))
        details.replaceChildren(view)
        details.scrollTop=0
    }catch(e){if(!signal.aborted)details.replaceChildren(empty(e.message))}
}
$('filter').oninput=()=>{clearTimeout(filterTimer);filterTimer=setTimeout(drawDetails,120)}
const split=$('split'),section=document.querySelector('section')
function resize(height){
    const ratio=Math.min(80,Math.max(15,height/section.clientHeight*100))
    section.style.setProperty('--panel',ratio+'%')
}
split.onpointerdown=e=>split.setPointerCapture(e.pointerId)
split.onpointermove=e=>{
    if(split.hasPointerCapture(e.pointerId))resize(section.getBoundingClientRect().bottom-e.clientY)
}
split.onkeydown=e=>{
    if(!['ArrowUp','ArrowDown'].includes(e.key))return
    e.stopPropagation();e.preventDefault()
    resize(document.querySelector('article').clientHeight+(e.key==='ArrowUp'?25:-25))
}
watch()
