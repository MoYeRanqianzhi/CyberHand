// Run only as a disposable protocol peer of the Rust integration test.
// No driver starts the browser. Use a matching Playwright client release.
const assert = require('node:assert/strict')
const [engine,mode] = process.argv.slice(2)
const type = require(process.env.CH_TEST_PLAYWRIGHT_CORE)[engine]
const connect = () => type.connect(process.env.CH_ENDPOINT,{timeout:7000})
// A malformed response can close the connection inside the validator
// after it has already removed the waiting operation from its table.
setTimeout(()=>{throw Error('channel client deadline exceeded')},45000).unref()
async function test(){
    const first = await connect()
    if(mode==='shared'){
        assert.equal(first.contexts().length,1)
        const [page] = first.contexts()[0].pages()
        assert.equal(await page.title(),'Shared')
        assert.equal(await page.evaluate(()=>document.title),'Shared')
        await first.close()
        return
    }
    const second = await connect()
    assert.equal(first.contexts().length,0)
    assert.equal(second.contexts().length,0)
    const left = await first.newContext({viewport:{width:620,height:420},locale:'en-US'})
    const right = await second.newContext()
    const a = await left.newPage()
    const b = await right.newPage()
    assert.equal(first.contexts().length,1)
    assert.equal(second.contexts().length,1)
    assert.equal(left.pages().length,1)
    assert.equal(right.pages().length,1)
    // The Windows WebKit shell can take several seconds to acknowledge
    // the first trusted mouse move or present the first frame over IPC.
    a.setDefaultTimeout(engine==='webkit' && process.platform==='win32'?15000:4000)
    await Promise.all([a.goto('data:text/html,<title>Left</title>'),b.goto('data:text/html,<title>Right</title>')])
    assert.equal(await a.title(),'Left')
    assert.equal(a.frames().length,1)
    assert(a.url().startsWith('data:'))
    assert.equal(await a.evaluate(()=>innerWidth),620)
    await a.setContent('<label>Login<input></label><button>Next</button>')
    if(engine==='webkit')assert.equal(await a.evaluate(()=>document.hasFocus()),true)
    await a.getByLabel('Login').fill('hello')
    assert.equal(await a.locator('input').inputValue(),'hello')
    // A short, explicit deadline must still cancel lookup before input.
    await assert.rejects(a.locator('#absent').click({timeout:100}),{name:'TimeoutError'})
    await a.evaluate(()=>{
        window.clicks=[]
        document.querySelector('button').onclick=e=>{
            window.clicks.push(e.isTrusted)
            e.target.textContent='OK'
        }
    })
    await a.getByRole('button',{name:'Next'}).click()
    assert.deepEqual(await a.evaluate(()=>window.clicks),[true])
    assert.equal(await a.getByText('OK',{exact:true}).count(),1)
    assert.equal(await a.getByRole('button').evaluate(el=>el.textContent),'OK')
    const h = await a.evaluateHandle(()=>({a:4}))
    assert.equal(await h.evaluate((o,n)=>o.a+n,3),7)
    assert.equal(await a.evaluate(({obj})=>obj.a,{obj:h}),4)
    await h.dispose()
    const x={date:new Date(2030,0,2),big:654321987654321987654321n,bytes:new Int16Array([5,81]),v:NaN}
    x.self=x
    const y=await a.evaluate(x=>x,x)
    assert.equal(y.self,y)
    assert.deepEqual(y,x)
    const bytes=await a.screenshot()
    assert.equal(bytes[0],137)
    const output=a.waitForEvent('console')
    await a.evaluate(()=>console.log('abc'))
    assert.equal((await output).text(),'abc')
    a.once('dialog',d=>d.accept('accepted'))
    assert.equal(await a.evaluate(()=>prompt('Hi')),'accepted')
    await left.addCookies([{name:'owner',value:'left',url:'https://example.test'}])
    assert.equal((await left.cookies())[0].value,'left')
    assert.deepEqual(await right.cookies(),[])
    await first.close()
    assert.equal(await b.title(),'Right')
    await right.close()
    assert.equal(second.contexts().length,0)
    await second.close()
}
test().then(()=>console.log(engine,mode,'passed'),error=>{console.error(error);process.exitCode=1;process.exit(1)})
