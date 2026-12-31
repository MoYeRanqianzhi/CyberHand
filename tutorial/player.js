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
let profile = lessons[lang].example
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
// The new chapter should be visible when paused, with the first consonant
// still ahead of the playhead. The editor knows each take's pre-roll.
const entrance = ch => ch?.entry ?? 0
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
    // A collapsed snippet must be visible for selection on file: pages.
    const block = code.closest("details")
    if (block) block.open = true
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
  // "Go" is a provider ID. Do not jump to a different chapter because
  // its pricing explanation includes the words "pay as you go".
  const exact = nodes.some(row => row.id === word)
  for (const row of nodes) row.button.hidden = exact ? row.id !== word : !row.text.includes(word)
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
    files: tr("进阶配置", "Advanced settings"),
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
    const btn = button("", () => jump(entrance(ch)))
    btn.append(element("time", clock(ch.start)), element("span", ch.title))
    nav.append(btn)
    // Both sets of keywords are useful in either edition, e.g. searching
    // for "阿里云" in English, or "Anthropic" in Chinese.
    const text = Object.values(lessons).map(e => {
      const other = e.chapters[i]
      return [other.id, other.title, other.intro, ...other.fields.flat()].join(" ")
    }).join(" ")
    nodes.push({button:btn, id:normal(ch.id), text:normal(text)})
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
    const snippet = value.startsWith("{") && value.includes("\n")
    const left = element(snippet ? "details" : "div")
    const code = element("code")
    // Keep path components legible in the phone layout. A wbr gives the
    // browser a line break opportunity without adding a byte to Copy.
    if (snippet) {
      // Keep the same key, string and boolean colors as the video.
      // Never rebuild the data with an HTML parser or alter its spacing.
      for (const part of value.split(/("(?:[^"\\]|\\.)*"|\b(?:true|false)\b)/g)) {
        if (part.startsWith('"')) {
          const after = code.textContent.length + part.length
          const isKey = value.slice(after).trimStart().startsWith(":")
          code.append(element("span", part, isKey ? "key" : "value"))
        } else if (part === "true" || part === "false") code.append(element("span", part, "flag"))
        else code.append(part)
      }
    } else {
      const parts = value.split(/(?<=\/)(?!\/)/)
      for (const [i, part] of parts.entries()) {
        if (i) code.append(element("wbr"))
        code.append(part)
      }
    }
    // Keep the simple form fields immediately visible. A code example
    // remains copyable even while its JSON is folded. File-based readers
    // can compare several open documents in the advanced chapter.
    if (snippet) {
      field.classList.add("snippet")
      const summary = element("summary", caption)
      left.append(summary, code)
    } else left.append(element("span", caption), code)
    const btn = button(tr("复制", "Copy"), () => copy(code, btn))
    btn.setAttribute("aria-label", tr("复制", "Copy ") + caption)
    field.append(left, btn)
    fields.append(field)
  }
  get("tips").replaceChildren(...ch.tips.map(t => element("li", t)))
  get("links").replaceChildren(...ch.links.map(([t, url]) => link(t+" ↗", url)))
}
// Reuse the checked file examples exactly as exported. Keep the choice
// across language changes, independently of the movie's playback clock.
// No account data or secret can be entered or saved in the player.
function setupFiles(ch) {
  get("profiles").hidden = ch.id !== "files"
  if (ch.id !== "files") return fields(ch)
  const box = get("profile")
  const data = edition()
  title("profile-label", tr("配置文件示例", "Example files for"))
  box.replaceChildren()
  for (const row of chapters()) {
    if (row.id !== data.example && !Object.hasOwn(data.profiles, row.id)) continue
    const opt = element("option", row.title)
    opt.value = row.id
    opt.selected = profile === row.id
    box.append(opt)
  }
  box.onchange = () => {
    profile = box.value
    // If the reader is comparing two files, keep the same sections
    // open. A local model has no credentials file to carry across.
    const opened = Array.from(get("fields").querySelectorAll("details[open] summary"), x => x.textContent)
    fields(data.profiles[profile] ?? ch)
    for (const item of get("fields").querySelectorAll("details"))
      item.open = opened.includes(item.querySelector("summary").textContent)
  }
  fields(data.profiles[profile] ?? ch)
}
function shortcuts(ch) {
  const jumps = get("jumps")
  jumps.replaceChildren()
  const add = (id, label) => {
    if (hasChapter(id)) jumps.append(button(label+" →", () => jump(entrance(chapters()[byId(id)]))))
  }
  if (ch.id === "skill") {
    add("npm", tr("自己安装，从 npm 开始", "Install it yourself, starting with npm"))
    add("connect", tr("已安装，去接入模型", "Installed? Connect a model"))
  }
  if (ch.id === "npm") {
    add("auto", tr("一键安装", "One-command install"))
    add("scripts", tr("先检查脚本", "Inspect the script first"))
    add("cargo", tr("用 Cargo 编译", "Build with Cargo"))
  }
  if (ch.id === "auto") {
    add("path", tr("已安装，去设置路径", "Set up your path"))
    add("scripts", tr("先检查脚本", "Inspect the script first"))
  }
  if (ch.id === "scripts") add("path", tr("设置路径", "Set up your path"))
  if (["npm", "path", "cargo"].includes(ch.id)) add("check", tr("检查安装与启动", "Check and launch"))
  if (ch.id === "check") add("tray", tr("用鼠标操作", "Use the tray menu"))
  if (ch.id === "tray" || ch.id === "check") add("connect", tr("接入模型", "Connect a model"))
  if (ch.id === "connect") {
    add("openai", tr("看完整演示", "Full walkthrough"))
    add("local", tr("用本地模型", "Use a local model"))
    add("files", tr("直接编辑配置文件", "Edit configuration files"))
  }
  if (active >= byId("openai") && active < byId("first")) {
    add("first", tr("配好了，发送第一条消息", "Ready? Send your first message"))
    if (ch.id !== "files") {
      jumps.append(button(tr("配置文件写法 →", "See file setup →"), () => {
        profile = ch.id
        jump(entrance(chapters()[byId("files")]))
      }))
    }
  }
  if (ch.id === "first") add("help", tr("遇到问题，查看排错", "Troubleshoot setup"))
}
function sync(t) {
  progress(t)
  const index = Math.max(0, chapters().findLastIndex(ch => ch.start <= t + .0001))
  const ch = chapters()[index]
  if (index !== active) {
    nodes[active]?.button.removeAttribute("aria-current")
    active = index
    nodes[index].button.setAttribute("aria-current","true")
    title("caption", ch.title)
    title("now", number(index+1)+" / "+chapters().length+"    ·    "+clock(ch.start)+" – "+clock(ch.end))
    title("summary", ch.intro)
    setupFiles(ch)
    shortcuts(ch)
    line = -1
    lines = ch.cues.map(([at, text]) => {
      const btn = formats.length ? button("", () => jump(at===ch.start ? entrance(ch) : at)) : element("p")
      btn.append(element("time", clock(at)), element("span", text))
      return btn
    })
    get("talk").replaceChildren(...lines)
    reveal()
  }
  const next = Math.max(0, ch.cues.findLastIndex(([at]) => at <= t + .0001))
  if (formats.length && line !== next) {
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
  // The compact guide has no player. Bring the new heading back into
  // view after a chapter selected from the bottom of a long set of notes.
  const anchor = formats.length ? video : get("chapter")
  const rect = anchor.getBoundingClientRect()
  if (rect.top < -40 || rect.bottom > innerHeight + 40)
    anchor.scrollIntoView({block:"start"})
}
function transcriptTime(next) {
  // A chapter and cue index refer to the same action in both editions.
  const t = video.readyState >= 1 ? video.currentTime : pending
  // Seeking with the native scrubber updates currentTime immediately.
  // The timeupdate event and the highlighted row can trail it by a frame.
  // Resolve both indexes from the actual clock even during a pending seek.
  const i = Math.max(0, chapters().findLastIndex(ch => ch.start <= t + .0001))
  const old = chapters()[i], newer = lessons[next].chapters[i]
  const pos = Math.max(0, old.cues.findLastIndex(([at]) => at <= t + .0001))
  // Pair the same pressed letter or input checkbox in the two edits.
  // Ordinary narration uses just the two ends of the spoken sentence.
  const bounds = ch => {
    const start = ch.cues[pos][0]
    const marks = (ch.spelling?.[pos] ?? ch.switches?.[pos] ?? []).map(at => start + at)
    return [start, ...marks, ch.cues[pos+1]?.[0] ?? ch.end]
  }
  if (pos === 0 && t <= old.entry + .001) return newer.entry
  const from = bounds(old), to = bounds(newer)
  const k = Math.max(0, Math.min(from.length-2, from.findLastIndex(at => at <= t)))
  const fraction = Math.min(1, Math.max(0, (t-from[k]) / (from[k+1]-from[k])))
  return to[k] + fraction * (to[k+1]-to[k])
}
function openPrint(t, play) {
  pending = t
  resume = play
  get("notice").style.display = "none"
  // At a chapter link or a paused switch, Chrome can report the requested
  // time and still show the title poster indefinitely with metadata alone.
  // Ask it to decode the selected frame. The initial landing page keeps
  // its lightweight poster until the viewer starts watching.
  const needsFrame = formats.length && t > 0
  if (needsFrame) video.removeAttribute("poster")
  else video.poster = slug()+".jpg"
  video.preload = needsFrame ? "auto" : "metadata"
  video.setAttribute("aria-label", edition().title)
  if (!formats.length) {
    // The optional handout-only build has no media and no broken path.
    video.closest(".movie").hidden = true
    document.querySelector(".layout").classList.add("handout")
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
  const initialChapter = active < 0 && chapters().find(ch => ch.id === location.hash.slice(1))
  const t = active < 0 ? entrance(initialChapter) : transcriptTime(next)
  const playing = !video.paused
  lang = next
  active = line = -1
  document.documentElement.lang = next === "zh" ? "zh-Hans" : "en"
  document.title = edition().title
  title("title", edition().title.replace(/^CyberHand /, ""))
  title("credits", tr("曼波  ·  AI 合成配音", "Manbo  ·  AI-generated narration"))
  title("chapters", tr("章节", "Chapters"))
  title("length", clock(edition().duration))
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
  fold(Boolean(initialChapter && narrow.matches) || outline.classList.contains("fold"))
  openPrint(t,playing)
  icons()
}

// Browser chrome normally obscures the last line when paused. Put an
// accessible transport just below the video so the written steps stay clear.
const screenArea = get("screen")
const play = get("play")
const expand = get("expand")
const sound = get("sound")
const seek = get("seek")
const volume = get("volume")
function control(el,label) {
  el.title = label
  el.setAttribute("aria-label",label)
}
function progress(t) {
  if (!formats.length) return
  const end = edition().duration
  seek.max = String(end)
  seek.value = String(Math.max(0,Math.min(t,end)))
  seek.style.setProperty("--done",(100*t/end)+"%")
  const shown = clock(t)+" / "+clock(end)
  seek.setAttribute("aria-valuetext",shown)
  title("time",shown)
}
function icons() {
  const muted = video.muted || !video.volume
  const full = Boolean(document.fullscreenElement)
  control(play, video.paused ? tr("播放","Play") : tr("暂停","Pause"))
  control(sound, muted ? tr("打开声音","Unmute") : tr("静音","Mute"))
  control(expand, full ? tr("退出全屏","Exit full screen") : tr("全屏","Full screen"))
  control(seek,tr("播放进度","Seek"))
  control(volume,tr("音量","Volume"))
  get("playIcon").setAttribute("d",video.paused ? "M6 4L21 12 6 20Z" : "M6 5h4v14H6zM14 5h4v14h-4Z")
  get("soundIcon").setAttribute("d",muted ? "M16 9l6 6m-6 0l6-6" : "M16 8q4 4 0 8M19 5q7 7 0 14")
  get("expandIcon").setAttribute("d",full
    ? "M9 4v5H4m16 0h-5V4M4 15h5v5m6 0v-5h5"
    : "M4 9V4h5m6 0h5v5M4 15v5h5m6 0h5v-5")
  volume.value = String(muted ? 0 : video.volume)
  volume.style.setProperty("--done",Number(volume.value)*100+"%")
}
function togglePlay() {
  if (!formats.length) return
  if (video.paused) {
    video.play().catch(() => {})
  } else {
    resume = false
    video.pause()
  }
}
function seekTo(t) {
  pending = Math.max(0,Math.min(t,edition().duration))
  // Scrubbing before the first Play should reveal the command at that
  // timestamp even when the viewer never starts the audio.
  video.preload = "auto"
  video.removeAttribute("poster")
  if (video.readyState >= 1) video.currentTime = pending
  sync(pending)
}
async function fullscreen() {
  try {
    if (document.fullscreenElement) await document.exitFullscreen()
    else if (document.fullscreenEnabled) await screenArea.requestFullscreen()
    else if (video.webkitEnterFullscreen) video.webkitEnterFullscreen()
  } catch {
    flash(tr("当前窗口无法进入全屏", "Full screen is unavailable in this window."))
  }
}
if (formats.length) {
  for (const event of ["play","pause","volumechange","ended"])
    video.addEventListener(event,icons)
  document.addEventListener("fullscreenchange",icons)
  play.addEventListener("click",togglePlay)
  video.addEventListener("click",togglePlay)
  video.addEventListener("dblclick",fullscreen)
  volume.addEventListener("input", () => {
    video.volume = Number(volume.value)
    video.muted = false
  })
  sound.addEventListener("click", () => {
    if (video.volume === 0) {
      video.volume = .75
      video.muted = false
    } else video.muted = !video.muted
  })
  seek.addEventListener("input", () => seekTo(Number(seek.value)))
  expand.hidden = !document.fullscreenEnabled && !video.webkitEnterFullscreen
  expand.addEventListener("click",fullscreen)
  screenArea.addEventListener("keydown", e => {
    // Selects, native range controls and transport buttons retain their
    // browser keyboard behaviour. Shortcuts only apply to the video itself.
    if (e.target !== video || e.ctrlKey || e.metaKey || e.altKey) return
    const key = e.key.toLowerCase()
    if (key===" " || key==="k") togglePlay()
    else if (key==="arrowleft") seekTo(video.currentTime-5)
    else if (key==="arrowright") seekTo(video.currentTime+5)
    else if (key==="m") sound.click()
    else if (key==="f") fullscreen()
    else return
    e.preventDefault()
  })
  // Limit seek steps with the keyboard to one second. A pointer can still
  // scrub in 10 ms increments, which is finer than a single movie frame.
  seek.addEventListener("keydown", e => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return
    seekTo(video.currentTime+(e.key==="ArrowLeft" ? -1 : 1))
    e.preventDefault()
  })
  get("bar").hidden = false
  video.controls = false
}

video.addEventListener("loadedmetadata", () => {
  video.playbackRate = Number(speed.value)
  if (pending > 0) video.currentTime = Math.min(pending,video.duration)
  if (resume) video.play().catch(() => {})
  resume = false
})
for (const event of ["seeking", "seeked", "timeupdate"])
  video.addEventListener(event, () => {
    if (video.readyState >= 1) sync(video.currentTime)
  })
video.addEventListener("error", () => {
  const file = slug()+"-"+quality.value+"p.mp4"
  title("notice", tr("无法播放 "+file+"。把视频放在 index.html 旁边，或用系统播放器打开。",
    "Cannot play "+file+". Keep the file next to index.html or open it in your video player."))
  get("notice").style.display = "block"
})
for (const size of formats)
  quality.add(new Option(size === 2160 ? "4K" : "1080p", String(size)))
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
  if (ch) jump(entrance(ch))
})
language(lang)
