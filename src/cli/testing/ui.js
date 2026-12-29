// The page sends only IDs returned by the collection pass. No test or
// reporter string is interpreted as markup, a resource path or a command.
'use strict'
const $=key=>document.getElementById(key)
function el(tag,text,style){
    const n=document.createElement(tag)
    if(text!=null)n.textContent=text
    if(style)n.className=style
    return n
}
function button(title,click){
    const node=el('button',title)
    node.onclick=click
    return node
}
const press=(b,on)=>b.setAttribute('aria-pressed',String(on))
const empty=text=>el('div',text,'empty')
const ms=n=>n==null?'':n<1000?n+'ms':(n/1000).toFixed(2)+'s'
function notice(text){
    $('alert').hidden=!text
    $('alert').textContent=text||''
}
async function request(path,data,type='json',signal){
    const response=await fetch(path,{signal,...(data!=null?{method:'POST',body:data}:{})})
    if(!response.ok)throw Error(await response.text())
    return response[type]()
}
let state,chosen,visible=[],onlyFailed=false,tab='Source',reader,connecting=false,exiting=false
const checked=new Set(),collapsed=new Set(),panel=$('panel')
const ids=()=>visible.filter(t=>checked.has(t.id)).map(t=>t.id)
function selection(){
    const selected=ids().length
    $('count').textContent=selected+' of '+visible.length+' selected'
    $('all').checked=selected>0&&selected===visible.length
    $('all').indeterminate=selected>0&&selected<visible.length
    $('run').disabled=state.busy||!selected
    $('watch').disabled=!state.watching&&!selected
    $('watch').textContent=state.watching?'Watching '+state.watching.length:'Watch'
    press($('watch'),!!state.watching)
}
function badges(){
    const counts={}
    for(const test of state.tests)counts[test.status]=(counts[test.status]||0)+1
    $('counts').replaceChildren()
    let done=0
    for(const key of ['passed','failed','flaky','skipped','interrupted','running']){
        if(!counts[key])continue
        $('counts').append(el('span',counts[key]+' '+key,key))
        if(key!=='running')done+=counts[key]
    }
    $('bar').style.width=(done/Math.max(1,state.tests.length))*100+'%'
    $('summary').textContent=state.tests.length+' tests '+ms(state.summary?.duration)
    $('status').textContent=state.stopping?'Stopping…':state.busy?(state.listing?'Collecting…':'Running…'):state.error?'Error':state.summary?.result||'Ready'
    $('stop').disabled=!state.busy||state.stopping||state.listing
    $('refresh').disabled=state.busy
}
function renderTree(){
    const tree=$('tree'),scroll=tree.scrollTop
    const query=$('search').value.toLowerCase()
    const project=$('project').value
    visible=state.tests.filter(t=>(!project||t.project===project)&&(!onlyFailed||t.status==='failed')
        &&[t.project,...t.path,...(t.tags||[])].join(' ').toLowerCase().includes(query))
    const groups=new Map()
    tree.replaceChildren()
    press($('failed'),onlyFailed)
    for(const test of visible){
        const name=[test.project,test.path[0]].filter(Boolean).join('  /  ')
        let container=groups.get(name)
        if(!container){
            container=el('details')
            container.open=!collapsed.has(name)
            container.ontoggle=()=>{if(container.isConnected)container.open?collapsed.delete(name):collapsed.add(name)}
            const title=el('summary')
            title.append(el('span',name,'cut'))
            container.append(title)
            groups.set(name,container)
            tree.append(container)
        }
        const row=el('div',null,'row case'+(chosen===test.id?' current':''))
        const checkbox=el('input')
        checkbox.type='checkbox'
        checkbox.setAttribute('aria-label','Select '+test.title)
        checkbox.checked=checked.has(test.id)
        checkbox.onchange=()=>{
            if(checkbox.checked)checked.add(test.id)
            else checked.delete(test.id)
            selection()
        }
        const nameButton=button('',()=>{
            chosen=test.id
            for(const item of tree.querySelectorAll('.current'))item.classList.remove('current')
            row.classList.add('current')
            show()
        })
        nameButton.title=test.path.join(' › ')
        nameButton.append(el('span',test.path.slice(1).join(' › ')||test.title,'cut'),el('small',ms(test.duration)),el('span',test.status,'badge '+test.status))
        row.append(checkbox,nameButton)
        container.append(row)
    }
    if(!visible.length)tree.append(empty('No matching tests'))
    tree.scrollTop=scroll
    selection()
}
function sync(next){
    if(state && next.revision<=state.revision)return
    const prior=new Set(state?.tests.map(t=>t.id))
    const available=new Set(next.tests.map(t=>t.id))
    for(const id of checked)if(!available.has(id))checked.delete(id)
    for(const id of available)if(!prior.has(id))checked.add(id)
    const loading=!!state?.busy
    state=next
    if(!available.has(chosen))chosen=next.tests[0]?.id
    if(loading&&!next.busy&&!next.listing){
        const failed=state.summary?.firstFailure
        if(available.has(failed)){chosen=failed;tab='Results'}
        else if(tab==='Source')tab='Results'
    }
    const project=$('project'),was=project.value
    project.replaceChildren(new Option('All projects',''))
    for(const name of new Set(next.tests.map(t=>t.project)))if(name)project.add(new Option(name,name))
    project.value=was
    notice(state.error||state.summary?.errors?.map(e=>e.message).join('\n'))
    badges()
    renderTree()
    show()
}
async function send(path,body=''){
    try{sync(await request(path,body))}
    catch(e){notice(e.message)}
}
async function connect(){
    if(connecting)return
    connecting=true
    try{
        sync(await request('status'))
        while(!exiting)sync(await request('updates/'+state.revision,''))
    }catch(e){
        if(!exiting){notice(e.message);setTimeout(connect,1500)}
    }finally{connecting=false}
}
$('refresh').onclick=()=>send('refresh')
$('run').onclick=()=>send('run',JSON.stringify(ids()))
$('single').onclick=()=>send('run',JSON.stringify([chosen]))
$('stop').onclick=()=>send('stop')
$('watch').onclick=()=>send('watch',JSON.stringify(state.watching?[]:ids()))
$('close').onclick=async()=>{
    exiting=true
    try{await request('close','')}catch{}
    document.body.replaceChildren(empty('Test explorer closed. You can close this tab.'))
}
$('all').onchange=e=>{
    for(const t of visible)e.target.checked?checked.add(t.id):checked.delete(t.id)
    renderTree()
}
$('failed').onclick=()=>{onlyFailed=!onlyFailed;renderTree()}
$('project').onchange=renderTree
$('search').oninput=renderTree
for(const label of ['Source','Results','Steps','Output','Artifacts']){
    $('tabs').append(button(label,()=>{tab=label;show()}))
}

function fileLinks(files){
    compareImages(panel,files,item=>'image/'+item.id)
    for(const item of files){
        const row=el('div',null,'row')
        row.append(el('span',item.name,'cut'))
        if(item.trace){
            const view=el('a','Open trace')
            view.href='trace/'+item.id+'/'
            view.target='_blank'
            view.rel='noopener'
            row.append(view)
        }
        const download=el('a','Download')
        download.href='file/'+item.id
        download.download=item.trace?'trace.zip':'attachment.bin'
        row.append(download)
        panel.append(row)
    }
}
function steps(items,depth=0){
    for(const step of items||[]){
        const row=el('div',null,'row')
        row.style.paddingLeft=Math.min(depth*15,120)+'px'
        row.append(el('span',step.title,'cut'+(step.error?' failed':'')),el('small',ms(step.duration)))
        panel.append(row)
        if(step.error)panel.append(el('pre',step.error.message,'failed'))
        steps(step.steps,depth+1)
    }
}
let displayed
async function show(){
    const test=state.tests.find(t=>t.id===chosen)
    $('single').disabled=!test||state.busy
    $('title').textContent=test?.title||'Select a test'
    $('path').textContent=test?[test.project,test.path[0]+':'+test.line].filter(Boolean).join('  /  '):''
    $('step').textContent=test?.step||''
    $('step').hidden=!test?.step
    for(const b of $('tabs').children)press(b,b.textContent===tab)
    const key=[chosen,tab,test?.status,state.busy?'active':state.revision].join('/')
    if(key===displayed)return
    displayed=key
    reader?.abort()
    reader=new AbortController()
    const signal=reader.signal
    panel.replaceChildren()
    if(!test)return
    try{
        if(tab==='Source'){
            const code=await request('source/'+chosen,null,'text',signal)
            if(signal.aborted)return
            const pre=el('pre',null,'source')
            let hit
            code.split(/\r?\n/).forEach((text,i)=>{
                const line=el('span',String(i+1).padStart(4)+'   '+text)
                if(i+1===test.line){hit=line;line.className='hit'}
                pre.append(line)
            })
            panel.append(pre)
            hit?.scrollIntoView({block:'center'})
            return
        }
        const info=await request('case/'+chosen,null,'json',signal)
        if(signal.aborted)return
        if(tab==='Artifacts')fileLinks(info.files)
        else{
            for(const attempt of info.results||[]){
                const title=el('div',null,'row')
                title.append(el('b','Attempt '+(attempt.retry+1)),el('span',attempt.status,attempt.status),el('small',ms(attempt.duration)))
                panel.append(title)
                if(tab==='Results'){
                    for(const error of attempt.errors||[])panel.append(el('pre',error.stack||error.message,'failed'))
                    for(const annotation of attempt.annotations||[])panel.append(el('pre',annotation.description||annotation.type))
                }else if(tab==='Steps')steps(attempt.steps)
                else for(const key of ['stdout','stderr'])for(const row of attempt[key]||[])panel.append(el('pre',row.text,key==='stderr'?'failed':''))
            }
            if(tab==='Results')fileLinks(info.files)
        }
        if(!panel.childNodes.length)panel.append(empty('No entries for this test'))
    }catch(e){if(!signal.aborted)panel.replaceChildren(empty(e.message))}
}
connect()
