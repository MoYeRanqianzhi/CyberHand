/* The two edits have independent speech timing. When changing language,
 * locate the same line and preserve progress within it. No network request,
 * saved account information or browser storage is needed to study offline.
 */
"use strict"
const lessons = /* EDITIONS */null
const formats = /* FORMATS */null
const get = id => document.getElementById(id)
const video = get("film")
const outline = get("outline")
const query = get("search")
const quality = get("quality")
const speed = get("speed")
const narrow = matchMedia("(max-width: 940px)")
const initial = new URLSearchParams(location.search)
let lang = (initial.get("lang") || document.documentElement.lang) === "en" ? "en" : "zh"
let active = -1, line = -1, feedbackTimer
let pending = 0, resume = false
let nodes = [], groups = [], lines = []

const tr = (zh, en) => lang === "zh" ? zh : en
const edition = () => lessons[lang]
const chapters = () => edition().chapters
const number = value => String(value).padStart(2, "0")
const clock = t => number(Math.floor(t / 60)) + ":" + number(Math.floor(t % 60))
const slug = () => "CyberHand-01-" + lang
const title = (id, text) => get(id).textContent = text
const byId = id => chapters().findIndex(ch => ch.id === id)
const normal = s => String(s).normalize("NFKC").toLowerCase().replace(/[\s._/:+-]+/g, "")
const hasChapter = id => chapters().some(ch => ch.id === id)
function element(tag, text, cls) {
  const el = document.createElement(tag)
  if (text !== undefined) el.textContent = text
  if (cls) el.className = cls
  return el
}
function button(text, action) {
  const el = element("button", text)
  el.type = "button"
  el.addEventListener("click", action)
  return el
}
function link(text, url, download = false) {
  const el = element("a", text)
  el.href = url
  if (download) el.download = url
  else {
    el.target = "_blank"
    el.rel = "noreferrer noopener"
  }
  return el
}
function flash(text) {
  const toast = get("feedback")
  toast.textContent = text
  toast.style.opacity = 1
  clearTimeout(feedbackTimer)
  feedbackTimer = setTimeout(() => {
    toast.style.opacity = 0
    toast.textContent = ""
  }, 2700)
}
async function copy(code, btn) {
  const value = code.textContent
  // file: URLs may have no clipboard access. Leave the actual value selected,
  // so an explicit Ctrl/Cmd+C works without an extension or a local web server.
  try {
    await navigator.clipboard.writeText(value)
  } catch {
    const range = document.createRange()
    range.selectNodeContents(code)
    const selection = window.getSelection()
    selection.removeAllRanges()
    selection.addRange(range)
    flash(tr("文字已选中，按 Ctrl+C 或 ⌘C 复制", "Selected. Press Ctrl+C or ⌘C to copy."))
    return
  }
  btn.textContent = tr("已复制", "Copied")
  btn.classList.add("ok")
  flash(tr("已复制", "Copied"))
  setTimeout(() => {
    btn.textContent = tr("复制", "Copy")
    btn.classList.remove("ok")
  }, 1600)
}
function fold(closed) {
  outline.classList.toggle("fold", closed)
  get("fold").setAttribute("aria-expanded", String(!closed))
  title("fold", closed ? tr("展开", "Show") : tr("收起", "Hide"))
  if (!closed) reveal()
}
function reveal() {
  const el = nodes[active]?.button
  if (!el || el.hidden || query.value || get("list").matches(":hover")) return
  // Only move the scrollable chapter list. Scrolling the document here
  // would interrupt anyone copying a URL or reading the follow-along notes.
  const nav = get("list")
  const rect = el.getBoundingClientRect(), box = nav.getBoundingClientRect()
  if (rect.top < box.top || rect.bottom > box.bottom)
    nav.scrollTop += rect.top - box.top - .38 * box.height
}
function filter() {
  const word = normal(query.value)
  for (const row of nodes) row.button.hidden = !row.text.includes(word)
  for (const group of groups)
    group.label.hidden = group.entries.every(b => b.hidden)
  get("empty").hidden = nodes.some(row => !row.button.hidden)
  if (!word) reveal()
}
function outlineView() {
  const headings = {
    skill: tr("安装与启动", "Install and launch"),
    connect: tr("接入模型", "Connect a model"),
    bailian: tr("百炼与千问", "Model Studio and Qwen"),
    minimax: tr("更多模型平台", "More model providers"),
    go: tr("订阅与本地模型", "Plans and local models"),
    first: tr("开始使用", "Start using CyberHand")
  }
  const nav = get("list")
  nav.replaceChildren()
  nodes = []
  groups = []
  for (const [i, ch] of chapters().entries()) {
    if (headings[ch.id]) {
      const label = element("div", headings[ch.id], "navlabel")
      groups.push({label, entries: []})
      nav.append(label)
    }
    const btn = button("", () => jump(ch.start))
    btn.append(element("time", clock(ch.start)), element("span", ch.title))
    nav.append(btn)
    // Both sets of keywords are useful in either edition, e.g. searching
    // for "阿里云" in English, or "Anthropic" in Chinese.
    const text = Object.values(lessons).map(e => {
      const other = e.chapters[i]
      return [other.id, other.title, other.intro, ...other.fields.flat()].join(" ")
    }).join(" ")
    nodes.push({button:btn, text:normal(text)})
    groups.at(-1).entries.push(btn)
  }
  const empty = element("div", tr("没有找到对应章节", "No matching chapters"))
  empty.id = "empty"
  nav.append(empty)
  filter()
}
function fields(ch) {
  const fields = get("fields")
  fields.replaceChildren()
  fields.hidden = ch.fields.length === 0
  for (const [caption, value] of ch.fields) {
    const field = element("div", undefined, "field")
    const left = element("div")
    const code = element("code", value)
    left.append(element("span", caption), code)
    const btn = button(tr("复制", "Copy"), () => copy(code, btn))
    btn.setAttribute("aria-label", tr("复制", "Copy ") + caption)
    field.append(left, btn)
    fields.append(field)
  }
  get("tips").replaceChildren(...ch.tips.map(t => element("li", t)))
  get("links").replaceChildren(...ch.links.map(([t, url]) => link(t+" ↗", url)))
}
function shortcuts(ch) {
  const jumps = get("jumps")
  jumps.replaceChildren()
  const add = (id, label) => {
    if (hasChapter(id)) jumps.append(button(label+" →", () => jump(chapters()[byId(id)].start)))
  }
  if (ch.id === "skill") add("connect", tr("已安装，去接入模型", "Installed? Connect a model"))
  if (ch.id === "npm") add("check", tr("安装完毕，去检查版本", "Check the installation"))
  if (ch.id === "connect") add("local", tr("用本地模型", "Use a local model"))
  if (active >= byId("openai") && active < byId("first"))
    add("first", tr("配好了，发送第一条消息", "Ready? Send your first message"))
  if (ch.id === "first") add("help", tr("遇到问题，查看排错", "Troubleshoot setup"))
}
function sync(t) {
  const index = Math.max(0, chapters().findLastIndex(ch => ch.start <= t + .0001))
  const ch = chapters()[index]
  if (index !== active) {
    nodes[active]?.button.removeAttribute("aria-current")
    active = index
    nodes[index].button.setAttribute("aria-current","true")
    title("caption", ch.title)
    title("now", number(index+1)+" / "+chapters().length+"    ·    "+clock(ch.start)+" – "+clock(ch.end))
    title("summary", ch.intro)
    fields(ch)
    shortcuts(ch)
    line = -1
    lines = ch.cues.map(([at, text]) => {
      const btn = button("", () => jump(at))
      btn.append(element("time", clock(at)), element("span", text))
      return btn
    })
    get("talk").replaceChildren(...lines)
    reveal()
  }
  const next = Math.max(0, ch.cues.findLastIndex(([at]) => at <= t + .0001))
  if (line !== next) {
    lines[line]?.classList.remove("current")
    line = next
    lines[line].classList.add("current")
  }
}
function jump(t) {
  pending = t
  resume = true
  sync(t)
  if (query.value) {
    query.value = ""
    filter()
  }
  if (narrow.matches) fold(true)
  if (video.readyState >= 1) video.currentTime = t
  if (formats.length && !video.error) video.play().catch(() => { /* Native controls remain usable. */ })
  const rect = video.getBoundingClientRect()
  if (rect.top < -40 || rect.bottom > innerHeight + 40)
    video.scrollIntoView({block:"start"})
}
function transcriptTime(next) {
  // A chapter and cue index refer to the same action in both editions.
  const t = video.readyState >= 1 ? video.currentTime : pending
  const old = chapters()[active], newer = lessons[next].chapters[active]
  const span = ch => (ch.cues[line+1]?.[0] ?? ch.end) - ch.cues[line][0]
  const fraction = Math.min(1,Math.max(0,(t - old.cues[line][0]) / span(old)))
  return newer.cues[line][0] + fraction * span(newer)
}
function openPrint(t, play) {
  pending = t
  resume = play
  get("notice").style.display = "none"
  video.poster = slug()+".jpg"
  video.setAttribute("aria-label", edition().title)
  if (!formats.length) {
    // The optional handout-only build has no media and no broken path.
    video.controls = false
    get("controls").style.display = "none"
    sync(t)
    return
  }
  video.src = slug()+"-"+quality.value+"p.mp4"
  video.defaultPlaybackRate = Number(speed.value)
  video.load()
  sync(t)
  if (play) video.play().catch(() => {})
}
function language(next) {
  const t = active < 0 ? (chapters().find(ch => ch.id === location.hash.slice(1))?.start ?? 0) : transcriptTime(next)
  const playing = !video.paused
  lang = next
  active = line = -1
  document.documentElement.lang = next === "zh" ? "zh-Hans" : "en"
  document.title = edition().title
  title("title", edition().title.replace(/^CyberHand /, ""))
  title("credits", tr("曼波  ·  AI 合成配音", "Manbo  ·  AI-generated narration"))
  title("chapters", tr("章节", "Chapters"))
  title("length", clock(Math.round(edition().duration)))
  title("words", formats.length
    ? tr("逐句讲稿，点击重听", "Transcript · select a line to replay")
    : tr("逐句讲稿", "Transcript"))
  title("rights", tr("使用 KdaiP 的 BertVITS2pp 曼波音色。配音经 AI 合成和剪辑，按 CC BY-NC-SA 4.0 非商业方式共享。",
    "AI-generated speech edited from KdaiP’s Manbo voice for BertVITS2pp. Narration is shared for noncommercial reuse under CC BY-NC-SA 4.0."))
  for (const btn of document.querySelectorAll("[data-lang]"))
    btn.setAttribute("aria-pressed", String(btn.dataset.lang === next))
  query.placeholder = tr("搜索平台、模型或步骤", "Find a provider, model or step")
  query.setAttribute("aria-label",query.placeholder)
  get("list").setAttribute("aria-label", tr("课程章节", "Lesson chapters"))
  quality.setAttribute("aria-label", tr("画质", "Resolution"))
  speed.setAttribute("aria-label", tr("播放速度", "Playback speed"))
  const downloads = [
    [tr("配置讲义","Setup guide"),"-guide.md"],
    [tr("完整讲稿","Transcript"),"-script.md"],
    [tr("章节时间","Chapters"),"-chapters.txt"],
    ["SRT",".srt"],["WebVTT",".vtt"]
  ]
  if (next === "zh") downloads.push(["TTS 读音稿","-tts.md"])
  get("downloads").replaceChildren(...downloads.map(([s, file]) => link(s,slug()+file,true)),
    link(tr("制作与授权","Credits and licenses"),"CREDITS.txt",true))
  if (formats.length)
    get("downloads").prepend(...formats.map(p => link(tr("下载 ","Download ")+p+"p",slug()+"-"+p+"p.mp4",true)))
  outlineView()
  fold(outline.classList.contains("fold"))
  openPrint(t,playing)
}

video.addEventListener("loadedmetadata", () => {
  video.playbackRate = Number(speed.value)
  if (pending > 0) video.currentTime = Math.min(pending,video.duration)
  if (resume) video.play().catch(() => {})
  resume = false
})
video.addEventListener("timeupdate", () => {
  if (video.readyState >= 1) sync(video.currentTime)
})
video.addEventListener("error", () => {
  const file = slug()+"-"+quality.value+"p.mp4"
  title("notice", tr("无法播放 "+file+"。把视频放在 index.html 旁边，或用系统播放器打开。",
    "Cannot play "+file+". Keep the file next to index.html or open it in your video player."))
  get("notice").style.display = "block"
})
for (const size of formats)
  quality.add(new Option(size === 2160 ? "4K · 2160p" : "1080p", String(size)))
quality.hidden = formats.length < 2
quality.addEventListener("change", () => openPrint(video.readyState ? video.currentTime : pending, !video.paused))
speed.addEventListener("change", () => video.playbackRate = Number(speed.value))
for (const btn of document.querySelectorAll("[data-lang]"))
  btn.addEventListener("click", () => {
    if (lang !== btn.dataset.lang) language(btn.dataset.lang)
  })
query.addEventListener("input", filter)
query.addEventListener("keydown", e => {
  if (e.key === "Enter") nodes.find(r => !r.button.hidden)?.button.click()
})
get("fold").addEventListener("click", () => fold(!outline.classList.contains("fold")))
window.addEventListener("hashchange", () => {
  const ch = chapters().find(c => c.id === location.hash.slice(1))
  if (ch) jump(ch.start)
})
language(lang)
