// The service worker is the only principal with debugger access. A live
// lease is bound to a specific tab, controller and attachment generation.
// No capability, page content or authorization survives a worker restart.
const clients = new Map()
const owners = new Map()
const ui = chrome.runtime.getURL("connect.html")
const refresh = () => chrome.runtime.sendMessage({op:"refresh"}).catch(() => {})
const web = url => /^https?:\/\//.test(url) || url === "about:blank"
const fail = message => { throw new Error(message) }
const describe = tab => ({id:tab.id, title:tab.title, url:tab.url})
const attached = lease => owners.get(lease.tab) === lease && !lease.client.closed
const groups = ["blue","purple","green","orange","cyan","red","pink","yellow","grey"]
const extensions = new Set(["Page.enable","Page.getFrameTree","Page.getLayoutMetrics","Page.captureScreenshot",
  "Page.printToPDF","Page.setLifecycleEventsEnabled","Page.bringToFront","Page.startScreencast",
  "Page.stopScreencast","Page.screencastFrameAck","Target.getTargetInfo","DOM.getDocument",
  "DOM.describeNode","DOM.querySelector","DOM.querySelectorAll","DOM.getBoxModel","DOM.getContentQuads",
  "DOM.getOuterHTML","DOM.getAttributes","DOM.getNodeForLocation","DOM.enable","DOM.disable","DOMSnapshot.captureSnapshot"])
const operations = new Set(["WebMCP.enable","WebMCP.invokeTool","WebMCP.cancelInvocation","Log.enable",
  "Page.navigate","Page.reload","Page.navigateToHistoryEntry","Page.getNavigationHistory",
  "Page.handleJavaScriptDialog","Page.setDocumentContent","Page.addScriptToEvaluateOnNewDocument",
  "Page.removeScriptToEvaluateOnNewDocument","Page.createIsolatedWorld","Page.stopLoading","Page.setBypassCSP",
  "DOM.resolveNode","DOM.requestNode","DOM.focus","DOM.scrollIntoViewIfNeeded","DOM.setInspectedNode",
  "DOM.getFrameOwner","Target.setAutoAttach","HeapProfiler.collectGarbage","Debugger.enable","Debugger.disable",
  "Debugger.pause","Debugger.resume","Debugger.stepOver","Debugger.getScriptSource","Debugger.setSkipAllPauses","CSS.enable","CSS.disable",
  "CSS.startRuleUsageTracking","CSS.stopRuleUsageTracking","CSS.getStyleSheetText","CSS.takeCoverageDelta"])
const networking = new Set(["Network.enable","Network.disable","Network.configureDurableMessages","Network.getResponseBody","Network.getRequestPostData",
  "Network.setCacheDisabled","Network.setExtraHTTPHeaders","Network.emulateNetworkConditions",
  "Network.emulateNetworkConditionsByRule","Network.overrideNetworkState","Network.setBypassServiceWorker",
  "Network.setUserAgentOverride","Network.setBlockedURLs","Network.getCookies"])

// Route only operations the UI actually describes. In particular there is
// no forwarding of Browser.*, browser-wide Storage.*, target attachment,
// worker management, file reads via IO.* or arbitrary protocol tunneling.
function authorize(lease, method, p) {
  const grants = lease.client.grants
  if (method === "Input.dispatchDragEvent" && p.data?.files?.length && !grants.has("files")) fail("File drop not granted")
  if (extensions.has(method) || method.startsWith("Accessibility.")) return
  if ((method === "DOM.setFileInputFiles" || method === "Page.setInterceptFileChooserDialog") && grants.has("files")) return
  if (grants.has("network") && (networking.has(method) || method.startsWith("Fetch."))) {
    if (method === "Network.getCookies" && (!Array.isArray(p.urls) || p.urls.length !== 1 || p.urls[0] !== lease.info.url))
      fail("Only the attached page URL is authorized")
    return
  }
  if (grants.has("interact")) {
    if (method === "Page.navigate" && !web(p.url)) fail("Only web navigation is allowed")
    if (operations.has(method) || /^(Input|Runtime|Emulation|Overlay|Profiler)\./.test(method)) return
  }
  fail("Not granted by the user: " + method)
}

function publish(client, message) {
  if (!client.closed && client.socket.readyState === WebSocket.OPEN) {
    if (client.socket.bufferedAmount > 32 * 1024 * 1024) {
      client.socket.close(1009,"Controller not reading events")
      return
    }
    client.socket.send(JSON.stringify(message))
  }
}
function announce(lease) {
  if (!attached(lease) || !lease.session || !lease.client.subscribed || lease.announced) return
  lease.announced = true
  publish(lease.client, {method:"Target.attachedToTarget",params:{
    sessionId:lease.session,targetInfo:{...lease.info,attached:true,tabId:lease.tab},waitingForDebugger:false
  }})
}
function retire(lease) {
  if (lease.announced) publish(lease.client, {method:"Target.detachedFromTarget",
    params:{sessionId:lease.session,targetId:lease.info.targetId}})
  lease.announced = false
  lease.session = null
  lease.children.clear()
}
async function release(lease, pause = false) {
  if (owners.get(lease.tab) !== lease || lease.releasing) return
  lease.releasing = true
  const active = !!lease.session
  retire(lease)
  if (active) await chrome.debugger.detach({tabId:lease.tab}).catch(() => {})
  if (!pause || lease.client.closed) {
    owners.delete(lease.tab)
    lease.client.tabs.delete(lease.tab)
    if (lease.grouped!==undefined) {
      const current = await chrome.tabs.get(lease.tab).catch(()=>null)
      if (current?.groupId===lease.grouped) await chrome.tabs.ungroup(lease.tab).catch(() => {})
      if (![...lease.client.tabs.values()].some(row=>row.grouped===lease.grouped))
        for (const [key,id] of lease.client.groups) if (id===lease.grouped) lease.client.groups.delete(key)
    }
  }
  lease.releasing = false
  await chrome.action.setBadgeText({tabId:lease.tab,text:pause ? "Ⅱ" : ""}).catch(() => {})
  refresh()
}

async function attach(lease) {
  const target = {tabId:lease.tab}
  await chrome.debugger.attach(target,"1.3")
  try {
    const {targetInfo} = await chrome.debugger.sendCommand(target,"Target.getTargetInfo")
    if (!attached(lease) || lease.client.paused) fail("Authorization ended while attaching")
    lease.info = targetInfo
    lease.session = crypto.randomUUID()
    await chrome.action.setBadgeText({tabId:lease.tab,text:"CH"})
    announce(lease)
  } catch (e) {
    await chrome.debugger.detach(target).catch(() => {})
    throw e
  }
}

async function claim(client, tab) {
  if (client.closed || client.paused || owners.has(tab.id)) fail("Tab no longer available")
  if (!web(tab.pendingUrl || tab.url)) fail("Only ordinary web tabs can be shared")
  const lease = {tab:tab.id,client,session:null,children:new Set(),info:{},announced:false}
  owners.set(tab.id,lease)
  client.tabs.set(tab.id,lease)
  try {
    await attach(lease)
    // Do not disturb an existing user group. An existing group is never
    // an implicit authorization for the other tabs in it.
    if (client.group && tab.groupId === -1 && attached(lease)) {
      const key = tab.windowId
      const known = client.groups.get(key)
      const id = await chrome.tabs.group(known === undefined ? {tabIds:[tab.id]} : {tabIds:[tab.id],groupId:known})
      client.groups.set(key,id)
      lease.grouped = id
      await chrome.tabGroups.update(id,{title:client.title,color:client.color})
    }
    refresh()
    return lease
  } catch (e) { await release(lease); throw e }
}

async function dispatch(client, {sessionId,method,params:p = {}}) {
  if (client.closed || client.paused) fail("Controller is paused or disconnected")
  if (!sessionId) {
    switch (method) {
      case "Browser.getVersion": return {product:"CyberHand/1",protocolVersion:"1.3",capabilities:[...client.grants]}
      case "Target.setAutoAttach":
        client.subscribed = !!p.autoAttach
        for (const lease of client.tabs.values()) announce(lease)
        return {}
      case "Target.createTarget": {
        if (!client.grants.has("interact") || !web(p.url) || p.browserContextId) fail("Cannot create this target")
        const tab = await chrome.tabs.create({url:p.url, active:!client.background&&!p.background})
        const lease = await claim(client,tab)
        return {targetId:lease.info.targetId}
      }
      case "Target.closeTarget": {
        const lease = [...client.tabs.values()].find(t=>t.info.targetId===p.targetId)
        if (!client.grants.has("interact") || !lease || !attached(lease)) fail("Cannot close this target")
        await chrome.tabs.remove(lease.tab)
        return {success:true}
      }
      default: fail("Browser-wide command denied")
    }
  }
  const lease = [...client.tabs.values()].find(t=>t.session===sessionId || t.children.has(sessionId))
  if (!lease || !attached(lease) || !lease.session) fail("Tab access ended")
  authorize(lease,method,p)
  if (method === "Page.bringToFront" && client.background) return {}
  const target = {tabId:lease.tab}
  if (sessionId !== lease.session) target.sessionId = sessionId
  const generation = lease.session
  const result = await chrome.debugger.sendCommand(target,method,p)
  if (!attached(lease) || lease.session!==generation) fail("Authorization ended before delivery")
  return result || {}
}

// A title is only a hint on the approval screen. Never select tabs on
// the user's behalf, and do not offer a group if even one member is in
// use or out of scope. Query the browser again when consent arrives.
async function previous(params) {
  const title = params.get("tabGroupTitle")
  if (!title || params.get("resumeSession")!=="true" || params.get("tabGroup")==="false") return
  const matches = (await chrome.tabGroups.query({color:"grey"})).filter(group => group.title===title)
  if (matches.length!==1) return
  const group = matches[0]
  const tabs = await chrome.tabs.query({groupId:group.id})
  if (!tabs.length || tabs.some(tab=>owners.has(tab.id) || !web(tab.pendingUrl || tab.url))) return
  return {id:group.id,window:group.windowId,tabs:tabs.map(tab=>tab.id)}
}

// Only a group that is still entirely managed by this connection can
// become a grey candidate. A tab moved by the user remains where it is.
async function park(client, id) {
  const group = await chrome.tabGroups.get(id)
  if (group.title!==client.title || group.color!==client.color) return
  const tabs = await chrome.tabs.query({groupId:id})
  if (!tabs.length || tabs.some(tab=>client.tabs.get(tab.id)?.grouped!==id)) return
  await chrome.tabGroups.update(id,{color:"grey"})
  for (const tab of tabs) {
    const lease = client.tabs.get(tab.id)
    if (lease) lease.grouped = undefined
  }
}

async function disconnect(client, remote = false) {
  if (client.closed) return
  client.closed = true
  clients.delete(client.id)
  clearInterval(client.heartbeat)
  client.socket?.close()
  const leases = [...client.tabs.values()]
  if (remote && client.resume && !client.closeTabs)
    await Promise.all([...client.groups.values()].map(id=>park(client,id).catch(()=>{})))
  await Promise.all(leases.map(async lease => {
    if (remote && client.closeTabs && owners.get(lease.tab)===lease && lease.session)
      await chrome.tabs.remove(lease.tab).catch(()=>{})
    await release(lease)
  }))
  refresh()
}

async function approve(params, {tabs,grants,group}) {
  const relay = new URL(params.get("mcpRelayUrl"))
  if (relay.protocol!=="ws:" || relay.hostname!=="127.0.0.1" || !relay.port ||
      relay.username || relay.password || relay.search || relay.hash ||
      !/^\/extension\/[a-f0-9-]{36}$/.test(relay.pathname) || params.get("protocolVersion")!=="3")
    fail("Invalid loopback invitation")
  const id = crypto.randomUUID()
  const code = relay.port+" · "+relay.pathname.slice(-8)
  const label = String(JSON.parse(params.get("client")).name).slice(0,160)
  const color = params.get("tabGroupColor")
  const title = (params.get("tabGroupTitle") || label).slice(0,160)
  const saved = group===undefined ? undefined : await previous(params)
  if (group!==undefined && (!saved || saved.id!==group || saved.tabs.length!==tabs.length ||
      !saved.tabs.every(id=>tabs.includes(id)))) fail("Group changed. Refresh and review the tabs again.")
  const client = {id,label,title,code,tabs:new Map(),groups:new Map(),grants:new Set(grants),
    resume:params.get("resumeSession")==="true",
    color:groups.includes(color)?color:groups[clients.size % groups.length],
    group:params.get("tabGroup")!=="false",background:params.get("background")==="true",
    closeTabs:params.get("closeTabsOnDisconnect")==="true",paused:false,closed:false}
  clients.set(id,client)
  try {
    if (!tabs.length) {
      const tab = await chrome.tabs.create({url:"about:blank",active:!client.background})
      await claim(client,tab)
    } else for (const id of tabs) {
      const tab = await chrome.tabs.get(id)
      if (saved && tab.groupId!==saved.id) fail("Tab moved. Review the group again.")
      await claim(client,tab)
    }
    if (saved) {
      // Reuse the group only for the exact set shown and approved.
      // Tabs added since the confirmation never join the connection.
      const current = await chrome.tabs.query({groupId:saved.id})
      if (current.length!==tabs.length || current.some(tab=>!client.tabs.has(tab.id)))
        fail("Group membership changed. Review the tabs again.")
      await chrome.tabGroups.update(saved.id,{color:client.color})
      client.groups.set(saved.window,saved.id)
      for (const lease of client.tabs.values()) lease.grouped = saved.id
    }
    const socket = client.socket = new WebSocket(relay.href)
    socket.onclose = () => disconnect(client,true)
    socket.onmessage = async event => {
      let request
      try {
        request = JSON.parse(event.data)
        const result = await dispatch(client,request)
        publish(client,{id:request.id,sessionId:request.sessionId,result})
      } catch (e) {
        if (request) publish(client,{id:request.id,sessionId:request.sessionId,error:{message:e.message}})
        else socket.close(1003,"Invalid packet")
      }
    }
    await new Promise((resolve,reject) => {
      socket.onopen = resolve
      socket.onerror = () => reject(new Error("Local request expired or unreachable"))
    })
    // Chrome may suspend an otherwise idle extension worker. No browser
    // polling is needed, and the timer ends with this socket.
    client.heartbeat = setInterval(()=>publish(client,{method:"CyberHand.alive",params:{}}),20000)
    return {id}
  } catch (e) { await disconnect(client); throw e }
}

chrome.debugger.onEvent.addListener((source,method,params={}) => {
  const lease = owners.get(source.tabId)
  if (!lease?.session || !lease.announced || lease.client.paused || !attached(lease)) return
  if (source.sessionId && !lease.children.has(source.sessionId)) return
  if (/^(Network|Fetch)\./.test(method) && !lease.client.grants.has("network")) return
  if (method==="Target.attachedToTarget") lease.children.add(params.sessionId)
  if (method==="Target.detachedFromTarget") lease.children.delete(params.sessionId)
  publish(lease.client,{sessionId:source.sessionId||lease.session,method,params})
})
chrome.debugger.onDetach.addListener(source => {
  const lease = owners.get(source.tabId)
  if (lease && !lease.releasing) release(lease)
})
chrome.tabs.onRemoved.addListener(id => {
  const lease = owners.get(id)
  if (lease) release(lease)
})
chrome.tabs.onCreated.addListener(tab => {
  const lease = owners.get(tab.openerTabId)
  if (lease?.session && lease.client.grants.has("popups") && web(tab.pendingUrl||tab.url))
    claim(lease.client,tab).catch(()=>{})
})
chrome.tabs.onUpdated.addListener((id,changes,tab) => {
  const lease = owners.get(id)
  if (!lease) return
  if ((changes.url && !web(changes.url)) || (lease.grouped!==undefined && changes.groupId!==undefined && changes.groupId!==lease.grouped)) {
    release(lease)
    return
  }
  if (lease.session && (changes.url || changes.title)) {
    lease.info.url = tab.url
    lease.info.title = tab.title
    publish(lease.client,{method:"Target.targetInfoChanged",params:{targetInfo:lease.info}})
    refresh()
  }
})
chrome.action.onClicked.addListener(() => chrome.tabs.create({url:ui}))

async function message(request, sender) {
  const params = new URL(sender.url).searchParams
  if (request.op==="approve") return approve(params,request)
  if (request.op==="available") {
    const tabs = (await chrome.tabs.query({})).filter(t=>web(t.pendingUrl||t.url)&&!owners.has(t.id)).map(describe)
    return {tabs,group:await previous(params)}
  }
  if (request.op==="list") return Promise.all([...clients.values()].map(async c=>({
    id:c.id,code:c.code,label:c.label,grants:[...c.grants],paused:c.paused,
    tabs:(await Promise.all([...c.tabs.keys()].map(id=>chrome.tabs.get(id).catch(()=>null)))).filter(Boolean).map(describe)
  })))
  const client = clients.get(request.id)
  if (!client) fail("Connection ended")
  if (request.op==="disconnect") await disconnect(client)
  else if (request.op==="revoke") {
    const lease = client.tabs.get(request.tab)
    if (lease) await release(lease)
  } else if (request.op==="pause" && !client.paused) {
    client.paused = true
    await Promise.all([...client.tabs.values()].map(t=>release(t,true)))
  } else if (request.op==="resume" && client.paused) {
    client.paused = false
    for (const t of client.tabs.values()) {
      try { await attach(t) } catch { await release(t) }
    }
  }
  refresh()
  return {}
}
chrome.runtime.onMessage.addListener((request,sender,reply)=>{
  if (sender.id!==chrome.runtime.id || !sender.url || sender.url.split("?")[0]!==ui) return
  message(request,sender).then(reply,e=>reply({error:e.message}))
  return true
})
