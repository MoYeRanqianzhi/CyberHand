// The fragment stays out of HTTP request targets and access logs.
// All external strings go into text nodes, input values or image data.
'use strict'
const el = id => document.getElementById(id)
const token = location.hash.slice(1)
const viewer = crypto.randomUUID()
let done = false
function status(message, error = false) {
  el('status').textContent = message
  el('status').classList.toggle('error', error)
}
const issue = error => status(error.message, true)
async function request(action, fields = {}, keepalive = false) {
  if (!token) throw Error('Open the complete private review link.')
  const reply = await fetch('/review', {
    method: 'POST', mode: 'same-origin', credentials: 'omit', redirect: 'error', keepalive,
    headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token },
    body: JSON.stringify({action, viewer, ...fields})
  })
  if (reply.status === 403) throw Error('This review link is invalid or expired.')
  const data = await reply.json()
  if (!reply.ok) throw Error(data.error || 'Request failed')
  return data
}
function finish(message) {
  done = true
  for (const section of document.querySelectorAll('section')) section.hidden = true
  el('exit').hidden = el('home').hidden = true
  status(message)
}
el('exit').onclick = () => request('cancel').then(() => finish('Review closed')).catch(issue)
function source(frame) {
  return 'data:' + frame.mime + ';base64,' + frame.base64
}
const target = (session, tab) => ({session:session.session, browserId:session.browserId, tab})
const cards = new Map()
let current = null, controlling = false, pending = false, inspectorPause
const screenImage = el('screen')
function controlled(value) {
  controlling = value
  screenImage.classList.toggle('active', value)
  el('control').textContent = value ? 'Release · Esc' : 'Take control'
  el('hint').textContent = value ? 'You control this tab. Press Escape to release.' :
    'Click inside the page to take control. Press Escape to release.'
}
async function release() {
  if (!current || (!controlling && !pending)) return
  const old = current
  controlled(false)
  pending = false
  await request('release', old, true)
}
function overview() {
  release().catch(issue)
  current = null
  screenImage.removeAttribute('src')
  el('detail').hidden = el('home').hidden = true
  el('overview').hidden = false
}
el('home').onclick = overview
function select(session, tab) {
  release().catch(issue)
  current = target(session, tab)
  screenImage.removeAttribute('src')
  el('overview').hidden = true
  el('detail').hidden = el('home').hidden = false
  el('address').value = ''
  el('tabs').replaceChildren()
  el('tabs').key = null
  status('Connecting…')
  refresh().catch(issue)
}
function drawGrid(sessions) {
  el('overview').hidden = false
  el('count').textContent = String(sessions.length)
  const ids = new Set(sessions.map(s => s.browserId))
  for (const [id,node] of cards) {
    if (ids.has(id)) continue
    node.remove()
    cards.delete(id)
  }
  for (const s of sessions) {
    const tab = s.tabs.find(t => t.id === s.selected) || s.tabs[0]
    let card = cards.get(s.browserId)
    if (!card) {
      card = el('card').content.firstElementChild.cloneNode(true)
      cards.set(s.browserId,card)
      el('grid').append(card)
    }
    card.querySelector('b').textContent = s.session + ' · ' + s.browserId.slice(0,8)
    const count = s.tabs.length === 1 ? '1 tab' : s.tabs.length + ' tabs'
    card.querySelector('small').textContent = s.debug.paused ? 'Paused' : s.controlled ? 'User control' : count
    card.querySelector('strong').textContent = tab?.title || tab?.url || 'No open tabs'
    card.querySelector('.url').textContent = tab?.url || ''
    card.disabled = !tab
    card.onclick = () => select(s, tab.id)
    if (!tab || card.busy) continue
    card.busy = true
    request('frame',target(s,tab.id)).then(frame => {
      if (card.isConnected) card.querySelector('img').src = source(frame)
    }).catch(e => {card.querySelector('.url').textContent=e.message}).finally(() => {card.busy=false})
  }
}
function updateTabs(s, tab) {
  const key = JSON.stringify(s.tabs) + tab.id
  const strip = el('tabs')
  if (strip.key !== key) {
    strip.key = key
    strip.replaceChildren()
    for (const t of s.tabs) {
      const button = document.createElement('button')
      button.textContent = t.title || t.url
      button.dataset.tab = t.id
      button.title = t.context + ' · ' + t.url
      button.setAttribute('aria-pressed', t.id === tab.id)
      button.onclick = () => select(s,t.id)
      strip.append(button)
    }
  }
  if (document.activeElement !== el('address')) el('address').value=tab.url
  const dbg = s.debug
  el('position').textContent = dbg.paused ? 'Paused · ' + dbg.location + ' · ' + dbg.action :
    dbg.next ? 'Breakpoint · ' + String(dbg.next) : s.session + ' · ' + s.browserId.slice(0,8)
  for (const button of document.querySelectorAll('[data-debug]')) {
    const action = button.dataset.debug
    button.hidden = (action === 'pause-next') === dbg.paused
    button.disabled = controlling || (dbg.paused && tab.id !== dbg.tab)
    button.onclick = () => request(action,{...current,pauseId:dbg.pauseId}).catch(issue)
  }
}
async function refresh() {
  if (done || document.hidden) return
  const selected = current
  const data = await request('list')
  if (selected !== current) return
  el('owner').textContent = data.controller
  if (data.annotate) return annotate(data)
  if (data.inspector) {
    const pinned = data.sessions.find(s=>s.debug.paused && s.tabs.some(t=>t.id===s.debug.tab))
    if (pinned && pinned.debug.pauseId !== inspectorPause) {
      inspectorPause = pinned.debug.pauseId
      if (selected?.tab !== pinned.debug.tab) return select(pinned,pinned.debug.tab)
    }
  }
  if (!selected) {
    status('Live')
    return drawGrid(data.sessions)
  }
  const s = data.sessions.find(s => s.browserId === selected.browserId)
  const tab = s?.tabs.find(t => t.id === selected.tab)
  if (!tab) {
    status('Waiting for this tab…')
    return
  }
  updateTabs(s,tab)
  const frame = await request('frame',{...selected,active:controlling})
  const image = new Image()
  image.src = source(frame)
  await image.decode()
  if (selected !== current) return
  if (selected.document && selected.document !== frame.document) {
    await release()
    if (selected !== current) return
  }
  selected.document = frame.document
  screenImage.src = image.src
  status('Live · ' + s.product)
}
async function tick() {
  try {await refresh()} catch(e) {issue(e)}
  if (!done && el('annotate').hidden) setTimeout(tick,document.hidden ? 1500 : current ? 160 : 900)
}
async function take() {
  if (controlling) return
  const t = current
  if (!t?.document) throw Error('Wait for a current frame.')
  pending = true
  try {
    await request('take',t)
    if (t !== current || !pending || document.hidden) {
      await request('release',t,true)
      throw Error('Tab changed before takeover.')
    }
    controlled(true)
    screenImage.focus({preventScroll:true})
  } finally {pending=false}
}
// Serialize input from one viewer. Skip superseded moves, never a
// button transition. Preserve the document seen at event dispatch.
let queue = Promise.resolve(), move = null
function input(action, args = {}, start = false) {
  const target = current, snapshot = {...current}
  if (!target || (!controlling && !pending && !start)) return
  if (action==='mousemove' && move) {move.args=args; return}
  const packet = {args}
  move = action==='mousemove' ? packet : null
  if (start && !controlling) pending = true
  queue = queue.then(async () => {
    if (packet === move) move = null
    if (current !== target || target.document !== snapshot.document) return
    if (start && pending) await take()
    if (controlling) await request(action,{...snapshot,...packet.args})
  }).catch(error=>{issue(error); release().catch(issue)})
}
el('control').onclick = () => (controlling ? release() : take()).catch(issue)
el('close').onclick = async () => {
  try {
    if (!confirm('Close this browser session?')) return
    await request('close',current)
    overview()
  } catch(e) {issue(e)}
}
for (const b of document.querySelectorAll('[data-nav]')) b.onclick = () => input(b.dataset.nav,{},true)
el('navigation').onsubmit = e => {e.preventDefault();input('goto',{url:el('address').value},true)}
function point(e,node,width,height) {
  const box = node.getBoundingClientRect()
  return [Math.max(0,Math.min(width-1,Math.floor((e.clientX-box.left)*width/box.width))),
          Math.max(0,Math.min(height-1,Math.floor((e.clientY-box.top)*height/box.height)))]
}
for (const event of ['pointerdown','pointermove','pointerup','wheel']) {
  screenImage.addEventListener(event,e => {
    e.preventDefault()
    const [x,y] = point(e,screenImage,screenImage.naturalWidth,screenImage.naturalHeight)
    if (event === 'wheel') return input('mousewheel',{x,y,dx:e.deltaX,dy:e.deltaY})
    if (event === 'pointermove') return input('mousemove',{x,y})
    const down=event==='pointerdown'
    if (down) screenImage.setPointerCapture(e.pointerId)
    input(down?'mousedown':'mouseup',{x,y,button:['left','middle','right','back','forward'][e.button]},down)
  }, {passive:false})
}
screenImage.oncontextmenu = e => e.preventDefault()
screenImage.onpointercancel = () => release().catch(issue)
for (const name of ['keydown','keyup']) screenImage.addEventListener(name,e => {
  if (!controlling) return
  e.preventDefault()
  if (e.key==='Escape') return void release().catch(issue)
  input(name,{key:e.key})
})
window.addEventListener('blur',()=>release().catch(issue))
window.addEventListener('pagehide',()=>release().catch(issue))
document.addEventListener('visibilitychange',()=>{if(document.hidden)release().catch(issue)})

// The image and tree are captured once by the host. Local previews are
// disposable. Only structured edits go back to the Rust compositor.
async function annotate(data) {
  const image = new Image()
  image.src = source(data)
  await image.decode()
  const canvas = el('drawing')
  canvas.width = image.naturalWidth
  canvas.height = image.naturalHeight
  const ctx = canvas.getContext('2d')
  const marks = [], undone = []
  let drawing = null, tool = 'rect'
  el('owner').textContent += ' · ' + data.browserId.slice(0,8)
  el('exit').textContent = 'Cancel'
  el('annotate').hidden = false
  status('Frozen screenshot')
  function paint(mark) {
    const [[x,y],[u,v]=[x,y]] = mark.points
    ctx.beginPath()
    ctx.lineWidth = 3
    ctx.lineJoin = ctx.lineCap = 'round'
    ctx.strokeStyle = ctx.fillStyle = mark.color
    if (mark.type === 'text') {
      ctx.font='18px system-ui'
      ctx.textBaseline='top'
      ctx.fillText(mark.text,x,y)
      return
    }
    if (mark.type==='rect') ctx.rect(x,y,u-x,v-y)
    if (mark.type==='ellipse') ctx.ellipse((x+u)/2,(y+v)/2,Math.abs(u-x)/2,Math.abs(v-y)/2,0,0,2*Math.PI)
    if (mark.type==='path' || mark.type==='arrow') {
      ctx.moveTo(x,y)
      for (const p of mark.points) ctx.lineTo(...p)
      if (mark.type==='arrow') {
        const a = Math.atan2(y-v,x-u)
        for (const r of [a-0.45,a+0.45]) {
          ctx.moveTo(u,v)
          ctx.lineTo(u+14*Math.cos(r),v+14*Math.sin(r))
        }
      }
    }
    ctx.stroke()
  }
  function redraw() {
    ctx.drawImage(image,0,0)
    marks.forEach(paint)
    if (drawing) paint(drawing)
    el('undo').disabled=!marks.length
    el('redo').disabled=!undone.length
    status('Frozen screenshot · '+marks.length+(marks.length===1?' mark':' marks'))
  }
  function add(mark) {
    marks.push(mark)
    undone.length=0
    drawing=null
    redraw()
  }
  for (const b of document.querySelectorAll('[data-tool]')) b.onclick=()=>{
    tool=b.dataset.tool
    for (const item of document.querySelectorAll('[data-tool]')) item.setAttribute('aria-pressed',item===b)
  }
  el('undo').onclick=()=>{if(marks.length)undone.push(marks.pop());redraw()}
  el('redo').onclick=()=>{if(undone.length)marks.push(undone.pop());redraw()}
  const position=e=>point(e,canvas,canvas.width,canvas.height)
  canvas.onpointerdown=e=>{
    if (e.button!==0 || drawing || marks.length>=128) return
    const mark={type:tool,points:[position(e)],color:el('color').value}
    if (tool==='text') {
      const value=prompt('Text for this point')
      if (value?.trim()) add({...mark,text:value.trim().slice(0,256)})
      return
    }
    canvas.setPointerCapture(e.pointerId)
    drawing=mark
  }
  function update(e) {
    const p=position(e), path=drawing.points
    if (tool==='path') {
      if (path.length<2048 && String(path.at(-1))!==String(p)) path.push(p)
    } else path[1]=p
  }
  canvas.onpointermove=e=>{if(drawing){update(e);redraw()}}
  canvas.onpointerup=e=>{
    if (!drawing) return
    update(e)
    const [a,b]=drawing.points
    if (b && String(a)!==String(b) && (!['rect','ellipse'].includes(tool) || (a[0]!==b[0] && a[1]!==b[1]))) add(drawing)
    else {drawing=null;redraw()}
  }
  canvas.onpointercancel=()=>{drawing=null;redraw()}
  el('submit').onclick=async()=>{
    el('submit').disabled=true
    try {
      await request('submit',{annotations:marks,notes:el('notes').value})
      finish('Review submitted')
    } catch(e) {issue(e);el('submit').disabled=false}
  }
  redraw()
}
tick()
