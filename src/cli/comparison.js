// Group within a single attempt or trace action. A display name only
// identifies a pair. The host supplies every URL, including in a trace
// where paths and names can be controlled by the recorded page.
function compareImages(parent, files, source) {
    const groups = new Map()
    for (const file of files) {
        if (!/^image\/(png|jpeg|webp)$/i.test(file.contentType)) continue
        const parts = /^(.+)-(expected|previous|actual|diff)\.(?:png|jpe?g|webp)$/i.exec(file.name)
        if (!parts) continue
        const [, name, role] = parts, key = JSON.stringify([file.actionOrdinal, name])
        if (!groups.has(key)) groups.set(key, {name, items:new Map()})
        const group = groups.get(key)
        // Keep ambiguous sets as separate downloads instead of comparing
        // a baseline from one invocation with pixels from another.
        if (group.items.has(role.toLowerCase())) group.ambiguous = true
        group.items.set(role.toLowerCase(), file)
    }
    function node(tag, label) {
        const item = document.createElement(tag)
        if (label) item.textContent = label
        return item
    }
    let first = true
    for (const {name, items, ambiguous} of groups.values()) {
        const base = items.has('expected') ? 'expected' : 'previous'
        if (ambiguous || !items.has(base) || !items.has('actual')) continue
        const box = node('details'), bar = node('div'), stage = node('div'), status = node('span')
        box.className = 'comparison'
        box.open = first
        first = false
        bar.className = 'comparison-tools'
        stage.className = 'comparison-stage'
        const caption = key => key[0].toUpperCase() + key.slice(1)
        const slider = node('input'), buttons = new Map(), images = new Map()
        slider.type = 'range'
        slider.value = '50'
        slider.setAttribute('aria-label', caption(base) + ' image width in percent')
        for (const [key, file] of items) {
            const image = node('img')
            image.loading = 'lazy'
            image.referrerPolicy = 'no-referrer'
            image.alt = caption(key) + ' · ' + name
            image.src = source(file)
            images.set(key, image)
            stage.append(image)
            if (file.preview) file.preview.hidden = true
        }
        let timer, current = base
        function draw(mode) {
            const split = mode === 'slider'
            slider.hidden = !split
            status.textContent = split ? caption(base) + ' / Actual' : caption(mode)
            for (const [key, image] of images) {
                const on = split ? key === base || key === 'actual' : key === mode
                image.style.visibility = on ? 'visible' : 'hidden'
                image.style.zIndex = key === base ? '1' : '0'
                image.style.clipPath = split && key === base ? 'inset(0 ' + (100 - slider.value) + '% 0 0)' : ''
            }
        }
        function select(mode) {
            clearInterval(timer)
            document.removeEventListener('visibilitychange', pause)
            for (const [key, button] of buttons) button.setAttribute('aria-pressed', String(key === mode))
            if (mode !== 'blink') return draw(mode)
            // Start only on an explicit gesture. Re-selecting Blink pauses
            // on the current image. Detached or hidden panels stop too.
            draw(current)
            document.addEventListener('visibilitychange', pause)
            timer = setInterval(() => {
                if (!box.isConnected || !box.open || !box.getClientRects().length || box.closest('[hidden],details:not([open])'))
                    return pause()
                current = current === base ? 'actual' : base
                draw(current)
            }, 650)
        }
        function pause() { select(current) }
        for (const key of ['diff','actual','expected','previous','slider','blink']) {
            if (!items.has(key) && key !== 'blink' && key !== 'slider') continue
            const button = node('button', caption(key))
            button.type = 'button'
            button.onclick = () => key === 'blink' && button.getAttribute('aria-pressed') === 'true' ? pause() : select(key)
            bar.append(button)
            buttons.set(key, button)
        }
        slider.oninput = () => draw('slider')
        bar.append(slider, status)
        box.append(node('summary', 'Image comparison · ' + name), bar, stage)
        box.ontoggle = () => { if (!box.open && buttons.get('blink').getAttribute('aria-pressed') === 'true') pause() }
        select(items.has('diff') ? 'diff' : 'actual')
        parent.append(box)
    }
}
