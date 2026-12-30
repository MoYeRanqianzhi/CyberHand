// Exercise the controls in the local director's review. This script has
// no endpoint except the loopback server started by check_review.py.
await browser.open({url:args.url})
try {
  await page.setViewportSize({width:1440,height:1000})
  const ready = async () => page.waitForFunction(() =>
    ["hero","bar"].every(id => {
      const pic = document.getElementById(id)
      return pic.complete && pic.naturalWidth>0
    }), null, {timeout:12000})
  const select = async selector => {
    await page.evaluate(s => document.querySelector(s).click(), selector)
    await ready()
  }
  const check = async () => page.evaluate(() => {
    const paths = ["hero","bar"].map(id => document.getElementById(id).src.split("/").pop())
    const width=document.documentElement.clientWidth
    const outside=[...document.querySelectorAll("main button,header,footer,main img")]
      .filter(item => item.getBoundingClientRect().right > width+1).length
    return {width, scroll:document.documentElement.scrollWidth, outside, paths}
  })
  await ready()
  const sizes = []
  for(const [width,height] of [[1440,1000],[1280,720],[820,1180],[390,844],[320,640]]){
    await page.setViewportSize({width,height})
    const result=await check()
    sizes.push(result)
    if(width===1440||width===390) await page.screenshot({path:"screen-"+width+".png"})
  }
  await page.setViewportSize({width:1440,height:1000})
  const tests=[]
  const zoom=[]
  for(const lang of ["zh","en"]){
    await select('.intro [data-lang="'+lang+'"]')
    for(const state of ["empty","draft","running","steer","files"]){
      await select('[data-state="'+state+'"]')
      const cur=await check()
      if(cur.paths[1]!==lang+"-"+state+".webp") throw Error("Incorrect editor plate "+cur.paths[1])
      tests.push(cur.paths[1])
    }
    for(const shot of ["harness","development","contact"]){
      await select('[data-shot="'+shot+'"]')
      const current=await check()
      const key=shot==="contact" ? shot : shot+"-"+lang
      if(current.paths[0]!==key+".webp") throw Error("Incorrect hero "+key)
      await page.getByRole("button",{name:"放大当前静帧",exact:true}).click()
      await page.waitForFunction(()=>{
        const img=document.getElementById("original")
        return document.querySelector("dialog").open && img.complete && img.naturalWidth>0
      },null,{timeout:12000})
      const shape=await page.evaluate(()=>{
        const img=document.getElementById("original")
        return [img.naturalWidth,img.naturalHeight,img.src.split("/").pop()]
      })
      if(shape[2].split(".")[0]!==key) throw Error("Wrong original "+shape[2])
      zoom.push(shape)
      await page.getByRole("button",{name:"关闭大图",exact:true}).click()
    }
  }
  await select('.controlset [data-lang="zh"]')
  await page.evaluate(()=>{
    document.querySelector("summary").click()
    for(const im of document.querySelectorAll("#archive img")) im.loading="eager"
  })
  await page.waitForFunction(()=>[...document.querySelectorAll("#archive img")]
      .every(pic=>pic.complete && pic.naturalWidth>0),null,{timeout:12000})
  const history=await page.evaluate(()=>document.querySelectorAll("#archive img").length)
  return {sizes,tests,zoom,history}
} finally {
  await browser.close()
}
