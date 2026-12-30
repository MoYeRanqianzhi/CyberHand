// Windows 11 Paint (简体中文 / English). Run from the repository root with
// cyberhand run --file examples/run/paint.js
const use = request => tools.computer_use(request)
const windows = async () => (await use({observe: "list-windows"})).data[0].windows
const view = async window_id => (await use({window_id, observe: "snapshot"})).data[0]
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms))
const find = (s, role, name) => s.nodes.find(n => n.role === role && name.test(n.name))
const button = (s, name) => find(s, "button", name)
const canvas = s => find(s, "group", /画布|\bcanvas\b/i)
const undo = s => button(s, /^(撤消|撤销|Undo)$/i)
const redo = s => button(s, /^(重做|Redo)$/i)
const paint = w => /^mspaint\.exe$/i.test(w.app)
const untitled = w => paint(w) && /^(无标题|Untitled)\s*[-–—]\s*(画图|Paint)$/i.test(w.title)
const runDialog = w => /^explorer\.exe$/i.test(w.app) && /^(运行|Run)$/i.test(w.title)

async function until(check, timeout, failure) {
    const end = Date.now() + timeout
    do {
        const result = await check()
        if (result) return result
        await sleep(100)
    } while (Date.now() < end)
    throw Error(failure)
}

function control(s, node, type = "click") {
    if (!node?.enabled || !node.ref_id) throw Error("Required control unavailable")
    return use({window_id: s.window.id, actions: [{type, ref: node.ref_id}]})
}

// Paint also exposes floating tooltips as top-level windows. A clean document
// must have a real canvas and no history in either direction. Even if every
// mark was undone, drawing would destroy the user's redo stack.
function clean(s) {
    return untitled(s.window) && !s.truncated && canvas(s)?.enabled &&
        undo(s)?.enabled === false && redo(s)?.enabled === false
}

// Win+R is global. Never replace an existing Run draft or type into whatever
// happens to have focus. Only submit the fixed command after reading it back
// from the same Explorer control. Ctrl+N could replace an existing document.
async function launch(before) {
    if ((await windows()).some(runDialog)) throw Error("Close the existing Run dialog first")
    await use({actions: [{type: "press", key: "win+r"}]})
    const dialog = await until(async () => {
        const w = (await windows()).find(w => w.active && runDialog(w))
        if (!w) return
        const s = await view(w.id)
        if (s.nodes.some(n => n.role === "textfield" && n.focused)) return s
    }, 4000, "Windows Run did not open")
    const window_id = dialog.window.id
    const ref = dialog.nodes.find(n => n.role === "textfield" && n.focused).ref_id
    const text = "mspaint.exe"
    await use({window_id, actions: [{type: "set-value", ref, text}]})
    const check = await view(window_id)
    if (!check.window.active || !runDialog(check.window) ||
        !check.nodes.some(n => n.role === "textfield" && n.focused && n.value === text))
        throw Error("Cannot verify the Paint command in Windows Run")
    await control(check, button(check, /^(确定|OK)$/i))

    // Splash windows can exist for several seconds before the ribbon and
    // canvas appear. Only a new window ID can satisfy an explicit launch.
    return until(async () => {
        const w = (await windows()).find(w => w.active && untitled(w) && !before.some(b => b.id === w.id))
        if (!w) return
        const s = await view(w.id)
        if (clean(s) && canvas(s).bounds?.width) return s
    }, 12000, "No new, untouched Paint document appeared")
}

// UI Automation "focus" only moves focus *within* a foreground window.
// Restoring the exact window works even when another Paint covers it. Wait
// for the animation to finish before using any physical screen coordinates.
async function bringForward(s) {
    if (s.window.active) return s
    const id = s.window.id
    if (s.window.bounds) {
        await control(s, button(s, /^(最小化|Minimize)$/i))
        s = await until(async () => {
            const doc = await view(id)
            if (!doc.window.bounds) return doc
        }, 2500, "Paint did not minimize")
    }
    await control(s, button(s, /^(还原|Restore)$/i))
    await until(async () => (await windows()).some(w => w.id === id && w.active && w.bounds),
        3000, "Paint could not take focus")
    await sleep(320)
    return view(id)
}

const before = await windows()
let candidate
for (const w of before.filter(untitled).sort((a, b) => Number(b.active) - Number(a.active))) {
    const s = await view(w.id)
    if (clean(s)) {
        candidate = s
        break
    }
}
const reused = !!candidate
let doc = await bringForward(candidate || await launch(before))
const {id, title} = doc.window

function requireCanvas(s) {
    const box = canvas(s)
    if (!s.window.active || s.window.id !== id || s.window.title.replace(/^\*/, "") !== title ||
        !box?.enabled || box.offscreen ||
        !box.bounds?.width || !box.bounds.height)
        throw Error("Paint lost focus or its canvas is unavailable")
    return box.bounds
}

// Paint reports only the visible portion of a scrolled image. Fit first,
// then compare the canvas aspect ratio with the document in the status bar.
// A small or straddling window gets one chance to maximize on one display.
const displays = (await use({observe: "list-displays"})).data.displays
const pencil = /^(铅笔|Pencil)$/i
const bucket = /^(填充|Fill|Fill with color)$/i
const ink = /^(靛蓝色|Indigo)$/i, blue = /^(青绿|Turquoise)$/i
const water = /^(淡青绿色|Light turquoise)$/i, snow = /^(白色|White)$/i
const sun = /^(橙色|Orange)$/i, gold = /^(金色|Gold)$/i
const size = s => find(s, "slider", /^(大小|Size)$/i)
const opacity = s => find(s, "slider", /^(不透明度|Opacity)$/i)
const primary = s => find(s, "radiobutton", /^(颜色|Color)\s*1\s*[:：]/i)
const swatch = (s, color) => find(s, "listitem", color)
const dimensions = s => find(s, "text", /^\s*\d+\s*[×x]\s*\d+/i)?.name.match(/\d+/g)
function displayFor(box) {
    return displays.find(d => box.x >= d.origin[0] && box.y >= d.origin[1] &&
        box.x + box.width <= d.origin[0] + d.width && box.y + box.height <= d.origin[1] + d.height)
}

async function fit(s) {
    if (!clean(s) || !s.window.active) throw Error("Paint changed while selecting the document")
    const fitButton = button(s, /^(适应窗口大小|Fit to window)$/i)
    if (fitButton?.enabled) {
        await control(s, fitButton)
        await sleep(220)
        s = await view(id)
    }
    return s
}

function usable(s) {
    const box = canvas(s)?.bounds
    const px = dimensions(s)
    return box && px && displayFor(box) && box.width >= 560 && box.height >= 336 &&
        Math.abs(box.height - box.width * px[1] / px[0]) <= 2 &&
        button(s, pencil)?.enabled && button(s, bucket)?.enabled &&
        [ink, blue, water, snow, sun, gold].every(color => swatch(s, color)?.enabled)
}

doc = await fit(doc)
const maximize = button(doc, /^(最大化|Maximize)$/i)
if (!usable(doc) && maximize?.enabled && clean(doc) && doc.window.active) {
    await control(doc, maximize)
    await sleep(350)
    doc = await fit(await view(id))
}
if (!usable(doc)) throw Error("Paint needs a visible canvas, full palette and status bar on one display")
const start = requireCanvas(doc)
const [imageWidth, imageHeight] = dimensions(doc)

// Use the exact color name. "Turquoise" is also the suffix of "Light
// turquoise" in the English palette, and choosing the wrong one loses ink.
function selected(s, color) {
    const slot = primary(s)
    return slot?.selected && color.test(slot.name.split(/[:：]/).pop().trim())
}

async function select(tool, color) {
    const s = await view(id)
    requireCanvas(s)
    if (!button(s, tool)?.checked) await control(s, button(s, tool))
    if (!primary(s)?.selected) await control(s, primary(s))
    if (!selected(s, color)) await control(s, swatch(s, color))
}

// The pencil has hard edges, keeping flood fills inside closed contours.
// Its slider reports a value but rejects UIA set-value. Focus the slider
// and use absolute keyboard positions, then verify the result in Paint.
await select(pencil, ink)
doc = await view(id)
const width = Math.max(3, Math.min(12, Math.round(Math.min(imageWidth / 1000, imageHeight / 600) * 3)))
async function setSlider(slider, target, keys) {
    if (parseInt(slider(doc)?.value) === target) return
    await control(doc, slider(doc), "focus")
    await use({actions: keys.map(key => ({type: "press", key}))})
    doc = await view(id)
    if (parseInt(slider(doc)?.value) !== target) throw Error("Paint did not apply the pencil settings")
}
await setSlider(size, width, ["home", ...Array(width - 1).fill("up")])
await setSlider(opacity, 100, ["end"])

// UIA returns physical desktop pixels. A gesture uses coordinates relative
// to one display, even on monitors to the left of the primary display.
const scale = Math.min(start.width / 1000, start.height / 600) * 0.96
let strokes = 0, fills = 0
async function locate() {
    const s = await view(id)
    const box = requireCanvas(s)
    const screen = displayFor(box)
    if (!screen || box.width !== start.width || box.height !== start.height)
        throw Error("Canvas size or display changed during drawing")

    // Check the Windows stacking order again after the snapshot. Refuse
    // coordinate input while a visible window covers any part of the canvas.
    const all = await windows()
    const index = all.findIndex(w => w.id === id && w.active)
    const now = all[index]?.bounds
    if (!now || now.x !== s.window.bounds.x || now.y !== s.window.bounds.y ||
        all.slice(0, index).some(({bounds: r}) => r &&
            r.x < box.x + box.width && r.x + r.width > box.x &&
            r.y < box.y + box.height && r.y + r.height > box.y))
        throw Error("Paint moved during observation, lost focus or its canvas is obstructed")
    const x = box.x - screen.origin[0], y = box.y - screen.origin[1]
    const point = ([u, v]) => [
        Math.round(x + box.width / 2 + (u - 500) * scale),
        Math.round(y + box.height / 2 + (v - 300) * scale)
    ]
    return {display: screen.id, point, region: {at: [x, y], size: [box.width, box.height]}, box, s}
}

// One gesture per observation lets a translated window pick up its new
// origin. Detect an intervening Undo or a new document before continuing.
async function draw(tool, color, paths) {
    await select(tool, color)
    for (const path of paths) {
        const {display, point, s} = await locate()
        const expected = strokes ? undo(s)?.enabled && redo(s)?.enabled === false : clean(s)
        if (!expected || !button(s, tool)?.checked || !selected(s, color))
            throw Error("Paint changed before the next gesture. Check the document, tool and color")
        if (tool === pencil) {
            const points = path.map(point)
            const duration_ms = Math.max(75, (points.length - 1) * 12)
            await use({display, actions: [{type: "stroke", points, duration_ms}]})
            strokes++
        } else {
            await use({display, actions: [{type: "click", at: point(path)}]})
            fills++
        }
    }
}
const lines = (color, ...paths) => draw(pencil, color, paths)
const fill = (color, ...points) => draw(bucket, color, points)

// An alpine lake, built entirely from Paint gestures. Coordinates that join
// two regions are identical in the drawing space and are rounded only once.
function arc(x, y, r, from, to, count) {
    return Array.from({length: count + 1}, (_, i) => {
        const a = (from + (to - from) * i / count) * Math.PI / 180
        return [x + r * Math.cos(a), y + r * Math.sin(a)]
    })
}

const frame = [
    ...arc(58, 58, 38, 180, 270, 10), ...arc(942, 58, 38, 270, 360, 10),
    ...arc(942, 542, 38, 0, 90, 10), ...arc(58, 542, 38, 90, 180, 10), [20, 58]
]
const ridge = [[207,332],[268,313],[347,278],[415,239],[467,196],[506,156],[550,100],
    [565,91],[584,94],[597,88],[619,91],[651,138],[686,178],[730,218],[776,251],[850,310]]
const snowline = [[467,196],[505,175],[480,217],[538,168],[517,225],[564,164],[559,187],
    [590,154],[583,193],[606,166],[638,214],[630,177],[678,216],[669,192],[730,218]]
await lines(ink, frame, [[20,355],[980,355]],
    [[20,260],[55,274],[89,293],[128,299],[168,319],[207,332],[282,355]],
    [[726,355],[799,327],[850,310],[909,283],[949,278],[980,265]],
    ridge, snowline, [[583,193],[494,294],[550,263],[431,355]])
await fill(ink, [85,330], [923,328], [649,288])
await fill(blue, [436,284])
await fill(water, [508,480])

await lines(sun, arc(234, 175, 98, 0, 360, 80))
await fill(sun, [234,175])

// Draw the boat after filling the lake so each sail has a uniform interior.
await lines(ink,
    [[687,371],[687,493]],
    [[676,381],[663,405],[644,433],[613,465],[594,480],[676,480],[676,381]],
    [[698,397],[719,419],[737,447],[745,474],[698,474],[698,397]],
    [[577,492],[765,492],[745,514],[608,514],[591,504],[577,492]])
await fill(ink, [671,503])
await fill(snow, [654,456])
await fill(sun, [712,450])
await lines(sun, [[686,371],[652,377],[686,383],[686,371],[661,377],[682,380],[682,374],[669,377],[686,377]])

// The same silhouettes at different scales give the two shores depth.
const trees = [[72,286,128],[125,303,81],[160,318,49],[900,290,66],[943,283,107]]
function fir([x, y, h]) {
    const side = [[0,-1],[.13,-.68],[.06,-.7],[.19,-.44],[.1,-.46],
        [.26,-.16],[.035,-.2],[.035,.04]]
    return [...side, ...side.slice().reverse().map(([u,v]) => [-u,v])].map(([u,v]) => [x+u*h,y+v*h])
}
await lines(ink, ...trees.map(fir))
await fill(ink, ...trees.map(([x,y,h]) => [x,y-h*.37]))

const gull = (x,y,r) => [[-1,-.28],[-.6,-.32],[-.27,-.24],[0,0],[.23,-.3],[.6,-.5],[1,-.52]]
    .map(([u,v]) => [x+r*u,y+r*v])
await lines(ink, gull(791,116,36), gull(854,88,23), gull(849,146,17))

// Split the mountain faces into a few long slivers of reflected light.
await lines(water, [[480,239],[410,296],[465,262],[370,319]],
    [[618,216],[652,273],[638,262],[701,323]], [[700,243],[750,291]],
    [[557,123],[543,149],[574,119]], [[604,107],[623,142]], [[659,435],[640,460],[657,452]])
await lines(snow, [[434,253],[366,291]], [[526,231],[479,284]], [[682,237],[705,270]],
    [[117,179],[203,179]], [[273,211],[354,211]], [[155,237],[291,237]],
    [[617,503],[693,503]])

// Horizontal strokes break up the reflections without touching the hull.
function ripples(rows) {
    return rows.map(([x,y,w]) => [[x,y],[x+w,y]])
}
await lines(blue, ...ripples([[26,366,148],[62,381,64],[38,399,42],[288,369,337],
    [370,383,170],[462,397,88],[409,411,72],[454,427,34],[777,368,185],[865,383,66],
    [823,396,60],[598,523,185],[641,538,71],[720,538,22],[675,550,44]]))
await lines(snow, ...ripples([[131,373,110],[284,377,132],[352,401,67],[515,390,63],
    [46,424,93],[310,450,127],[520,462,45],[376,501,82],[124,542,60],[403,555,113],
    [786,417,90],[853,462,92],[753,482,53],[810,511,61],[521,517,104],[716,529,83]]))
await lines(gold, ...ripples([[181,368,89],[227,398,62],[172,435,97],[220,468,51],[217,510,28]]))
await lines(sun, ...ripples([[209,383,104],[180,414,65],[229,450,68],[197,486,40],[231,526,16]]))

// Move the brush off the artwork before capturing. Paint draws its own
// live tip on the canvas even when the system cursor is hidden in captures.
await select(pencil, ink)
const result = await locate()
if (!undo(result.s)?.enabled)
    throw Error("Paint has no edits to undo. Check whether the drawing reached the canvas")
const shot = await use({display: result.display, actions: [
    {type: "move", at: [result.region.at[0] + 8, Math.max(0, result.region.at[1] - 12)]}, {type: "wait", ms: 180}
], observe: "screenshot", region: result.region})
return {window_id: id, reused, display: result.display, canvas: result.box, strokes, fills, path: shot.path}
