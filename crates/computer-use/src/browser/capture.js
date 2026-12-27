// One isolated-world transaction per document. Adopted sheets work in
// shadow roots and do not insert nodes into a page's child list. Restore
// only sheets and animations owned by this transaction, even if the page
// changed its own styles or started more animations during the capture.
async function(id,style,hideCaret,freeze,color){
  const transactions=globalThis.__chCaptures??=new Map()
  const remove=[],resume=[]
  transactions.set(id,()=>{
    transactions.delete(id)
    for(const release of remove)release()
    for(const animation of resume) {
      if(animation.playState==="idle" && animation.effect?.target?.isConnected)
        try{animation.play()}catch{}
    }
  })
  let maskColor
  if(color!==null){
    if(!CSS.supports("color",color))throw Error("Invalid screenshot mask color")
    const canvas=document.createElement("canvas")
    canvas.width=canvas.height=1
    const pen=canvas.getContext("2d")
    pen.fillStyle=color
    pen.fillRect(0,0,1,1)
    maskColor=Array.from(pen.getImageData(0,0,1,1).data)
  }
  const roots=[document]
  for(const root of roots){
    const walk=document.createTreeWalker(root,NodeFilter.SHOW_ELEMENT)
    while(walk.nextNode()){
      const shadow=walk.currentNode.shadowRoot
      if(shadow)roots.push(shadow)
    }
  }
  const sheets=[]
  for(const css of [style,hideCaret?"*{caret-color:transparent!important}":""]){
    if(!css)continue
    const sheet=new CSSStyleSheet()
    sheet.replaceSync(css)
    sheets.push(sheet)
  }
  if(sheets.length)for(const root of roots){
    root.adoptedStyleSheets=[...root.adoptedStyleSheets,...sheets]
    remove.push(()=>{root.adoptedStyleSheets=root.adoptedStyleSheets.filter(s=>!sheets.includes(s))})
  }
  // A finite transition needs its normal finish event. An endless
  // animation instead shows its unanimated state until restoration.
  function stop(){
    for(const root of roots)for(const a of root.getAnimations()){
      if(a.playState!=="running" && !a.pending)continue
      if(a.effect?.getComputedTiming().endTime===Infinity){
        a.cancel()
        resume.push(a)
      }else{
        try{a.finish()}catch{}
      }
    }
  }
  if(freeze)stop()
  // Measuring layout starts loading fonts required by newly applied CSS.
  document.documentElement?.getBoundingClientRect()
  await document.fonts.ready
  if(freeze && transactions.has(id))stop()
  return {ratio:devicePixelRatio,maskColor}
}
