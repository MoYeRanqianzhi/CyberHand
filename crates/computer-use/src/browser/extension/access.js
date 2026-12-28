// This page runs only on the extension's own origin. Titles, URLs and
// client labels are untrusted strings. They never enter HTML or a selector.
const get = id => document.getElementById(id)
const form = document.querySelector("form")
const params = new URLSearchParams(location.search)
const relay = params.get("mcpRelayUrl")
const call = async (op, args = {}) => {
  const reply = await chrome.runtime.sendMessage({op, ...args})
  if (reply?.error) throw new Error(reply.error)
  return reply
}
function element(kind, text) {
  const node = document.createElement(kind)
  if (text) node.textContent = text
  return node
}
function info(tab) {
  const box = element("div")
  box.append(element("strong", tab.title || "Untitled"), element("small", tab.url))
  return box
}
function failed(error) { get("error").textContent = error.message || String(error) }

async function request() {
  const controller = JSON.parse(params.get("client")).name
  const address = new URL(relay)
  const remote = address.port + " · " + address.pathname.slice(-8)
  get("heading").textContent = "Allow " + controller + " to use this browser?"
  get("message").textContent = "Local request " + remote + ". The name is supplied by the controller. Only approve requests you started. Shared tabs can expose private data and signed-in accounts."
  const {tabs:available,group} = await call("available")
  let selectedGroup
  get("pages").append(element("p","Choose existing tabs or leave the list empty to start in a new blank tab."))
  if (group && group.tabs.every(id=>available.some(tab=>tab.id===id))) {
    // Selection only changes checkboxes. The separate Allow action is
    // required for every connection, including a previously used title.
    const select = element("button","Select previous group")
    select.type = "button"
    select.onclick = () => {
      for (const input of form.querySelectorAll('input[name="tab"]'))
        input.checked = group.tabs.includes(Number(input.value))
      selectedGroup = group.id
    }
    get("pages").append(element("p","Previous group “" + params.get("tabGroupTitle") + "” · " + group.tabs.length + " tabs"),select)
  }
  for (const tab of available) {
    const label = element("label")
    const input = element("input")
    input.type = "checkbox"
    input.name = "tab"
    input.value = tab.id
    input.onchange = () => { selectedGroup = undefined }
    label.append(input, info(tab))
    get("pages").append(label)
  }
  get("warning").textContent = params.get("closeTabsOnDisconnect") === "true"
    ? "The controller requested that shared tabs close on disconnect."
    : "You can pause or revoke access from the CyberHand extension. Disconnecting leaves your tabs open."
  get("decline").onclick = () => window.close()
  form.onsubmit = async event => {
    event.preventDefault()
    const data = new FormData(form)
    const button = form.querySelector(".primary")
    button.disabled = true
    try {
      const grants = ["interact","network","files","popups"].filter(key => data.has(key))
      const tabs = data.getAll("tab").map(Number)
      await call("approve",{tabs, grants,group:selectedGroup})
      // Remove the one-use URL and show whom the user can disconnect.
      location.replace(chrome.runtime.getURL("connect.html"))
    } catch (e) { failed(e); button.disabled = false }
  }
  form.hidden = false
}

function action(text, op, id, tab) {
  const button = element("button", text)
  if (op === "revoke" || op === "disconnect") button.className = "danger"
  button.onclick = async () => {
    button.disabled = true
    try { await call(op, {id, tab}); await render() }
    catch (e) { failed(e); button.disabled = false }
  }
  return button
}

async function render() {
  const controllers = await call("list")
  const cards = []
  get("message").textContent = controllers.length
    ? "Access applies only to the tabs shown below. Revoking access preserves the tab."
    : "No active connections. Start an attachment from CyberHand to choose tabs."
  for (const entry of controllers) {
    const card = element("div")
    card.className = "controller"
    card.append(element("h2",entry.label),element("small",entry.code + " · " + (entry.paused ? "Paused" : "Connected")))
    card.append(element("p",["View",...entry.grants].join(" · ")))
    for (const tab of entry.tabs) {
      const row = element("article")
      row.append(info(tab), action("Revoke","revoke",entry.id,tab.id))
      card.append(row)
    }
    const footer = element("footer")
    footer.append(entry.paused ? action("Resume","resume",entry.id) : action("Pause","pause",entry.id),
      action("Disconnect","disconnect",entry.id))
    card.append(footer)
    cards.push(card)
  }
  get("controllers").replaceChildren(...cards)
}
if (relay) request().catch(failed)
else {
  chrome.runtime.onMessage.addListener(event => {
    if (event.op === "refresh") render().catch(failed)
  })
  render().catch(failed)
}
