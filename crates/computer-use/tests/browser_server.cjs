// Run only as a disposable protocol peer of the Rust integration test.
// No driver starts the browser. Use a matching Playwright client release.
const assert = require('node:assert/strict')
const http = require('node:http')
const {once} = require('node:events')
const [engine,mode] = process.argv.slice(2)
const type = require(process.env.CH_TEST_PLAYWRIGHT_CORE)[engine]
const connect = () => type.connect(process.env.CH_ENDPOINT,{timeout:7000})
// A malformed response can close the connection inside the validator
// after it has already removed the waiting operation from its table.
setTimeout(()=>{throw Error('channel client deadline exceeded')},45000).unref()
// The fixture only echoes data sent to its random loopback port. A
// server reply must survive another request until explicitly disposed.
async function api(left,right){
    const server=http.createServer(async(req,res)=>{
        const chunks=[]
        for await(const part of req)chunks.push(part)
        const bytes=Buffer.concat(chunks)
        res.setHeader('Content-Type','application/json')
        res.setHeader('X-Mixed-Case','echo')
        if(req.url.startsWith('/start'))res.setHeader('Set-Cookie','test=first; Path=/')
        res.end(JSON.stringify({path:req.url,method:req.method,body:bytes.toString('base64'),
            type:req.headers['content-type'],cookie:req.headers.cookie||''}))
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    try{
        const base='http://127.0.0.1:'+server.address().port
        const first=await left.request.post(base+'/start',{
            params:new URLSearchParams('a=1&a=2'),data:{z:5,a:2}
        })
        assert.equal(first.status(),200)
        assert.equal(first.headers()['x-mixed-case'],'echo')
        assert.equal((await first.serverAddr()).port,server.address().port)
        assert(first.timing().responseEnd>=first.timing().responseStart)
        assert.equal((await left.cookies(base))[0].value,'first')
        assert.deepEqual(await right.cookies(base),[])
        const form=await left.request.post(base+'/form',{form:{foo:'a + b'}})
        const reply=await form.json()
        assert.equal(reply.cookie,'test=first')
        assert.equal(Buffer.from(reply.body,'base64').toString(),'foo=a+%2B+b')
        const json=await first.json()
        assert.equal(json.path,'/start?a=1&a=2')
        assert.equal(json.type,'application/json')
        assert.equal(Buffer.from(json.body,'base64').toString(),'{"z":5,"a":2}')
        const data=Buffer.from([0,255,38,13])
        const binary=await right.request.put(base+'/raw',{data})
        assert.deepEqual(Buffer.from((await binary.json()).body,'base64'),data)
        const multipart=await left.request.post(base+'/file',{
            multipart:{test:{name:'a.bin',mimeType:'application/x-test',buffer:data}}
        })
        assert(Buffer.from((await multipart.json()).body,'base64').includes(data))
        assert.equal((await left.request.storageState()).cookies[0].value,'first')
        await left.request.clearCookies({name:/^TEST$/i})
        assert.deepEqual(await left.cookies(base),[])
        for(const item of [first,form,binary,multipart])await item.dispose()
        await assert.rejects(first.body(),/disposed/)
    }finally{
        server.close()
        server.closeAllConnections()
    }
}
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
    await api(left,right)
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
