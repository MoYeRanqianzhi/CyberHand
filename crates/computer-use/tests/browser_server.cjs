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
// Exercise the wire with real document and subresource requests. A
// redirect changes request identity, duplicate observations of one
// transfer do not. Another client must see none of the events.
async function network(a,b){
    const bytes=Buffer.from([0,255,17,4])
    const server=http.createServer(async(req,res)=>{
        if(req.url==='/jump'){
            res.writeHead(302,{Location:'/end'})
            return res.end()
        }
        if(req.url==='/echo'){
            const chunks=[]
            for await(const chunk of req)chunks.push(chunk)
            res.writeHead(201,{'Content-Type':'application/octet-stream','Content-Length':bytes.length})
            return res.end(Buffer.concat(chunks))
        }
        if(req.url==='/broken')return req.socket.destroy()
        if(req.url==='/from')return res.end(req.headers.referer||'none')
        if(req.url==='/changed'){
            const chunks=[]
            for await(const part of req)chunks.push(part)
            res.setHeader('Content-Type','application/json')
            return res.end(JSON.stringify([req.method,req.headers['x-keep'],req.headers['x-drop']??null,Buffer.concat(chunks).toString('hex')]))
        }
        res.setHeader('Content-Type','text/html; charset=utf-8')
        res.setHeader('X-Test-Channel','document')
        res.end('<title>Network</title><link rel="icon" href="data:,">')
    })
    const upstreamClose=Promise.withResolvers()
    server.on('upgrade',(req,socket)=>{
        const accept=require('node:crypto').createHash('sha1')
            .update(req.headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
        socket.on('error',()=>{})
        socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+'\r\n\r\n')
        // Wait for the browser's masked close acknowledgement before
        // ending TCP. An early FIN is an unclean close in Firefox.
        let pending=Buffer.alloc(0)
        socket.on('data',chunk=>{
            pending=Buffer.concat([pending,chunk])
            while(pending.length>=2){
                const length=6+(pending[1]&127)
                if(pending.length<length)return
                const opcode=pending[0]&15
                if(opcode===8 && req.url==='/forward-close'){
                    const payload=Buffer.from(pending.subarray(6,length))
                    for(let i=0;i<payload.length;i++)payload[i]^=pending[2+(i%4)]
                    upstreamClose.resolve(payload)
                    socket.write(Buffer.concat([Buffer.from([136,payload.length]),payload]))
                }
                pending=pending.subarray(length)
                if(opcode===8)return socket.end()
                socket.write(Buffer.concat([Buffer.from([130,bytes.length]),bytes,Buffer.from([136,2,3,232])]))
            }
        })
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    const base='http://127.0.0.1:'+server.address().port
    const events=[],other=[]
    const observe=request=>{if(request.url().startsWith(base))events.push(request)}
    const foreign=request=>other.push(request.url())
    a.on('request',observe)
    b.context().on('request',foreign)
    try{
        const loaded=a.waitForNavigation()
        const fromEvent=a.waitForResponse(base+'/end')
        const nav=await a.goto(base+'/jump')
        assert(nav)
        assert.equal(nav.status(),200)
        assert.equal(nav.url(),base+'/end')
        assert(nav===await loaded)
        assert(nav===await fromEvent)
        const current=nav.request(),before=current.redirectedFrom()
        assert(before)
        assert(before.redirectedTo()===current)
        assert(current.frame()===a.mainFrame())
        assert(current.isNavigationRequest())
        assert(events[0]===before && events[1]===current)
        assert.equal((await before.response()).status(),302)
        await assert.rejects((await before.response()).body(),/redirect/i)
        assert(await current.response()===nav)
        assert.equal(await nav.finished(),null)
        assert.equal(await nav.headerValue('X-Test-Channel'),'document')
        assert.equal(await nav.securityDetails(),null)
        assert.equal(await nav.httpVersion(),'HTTP/1.1')
        assert((await nav.text()).includes('Network'))
        assert.equal(await a.goto(base+'/end#fragment'),null)
        const next=await a.reload()
        assert(next && next!==nav && next.ok())
        const pending=a.waitForRequest(base+'/echo').then(async request=>[request,await request.response()])
        const reply=a.waitForResponse(base+'/echo')
        const done=a.waitForEvent('requestfinished',r=>r.url()===base+'/echo')
        await a.evaluate(async data=>{
            const r=await fetch('/echo',{method:'POST',body:new Uint8Array(data),headers:{'X-Input':'sent'}})
            await r.arrayBuffer()
        },Array.from(bytes))
        const [request,response]=await pending
        assert(request===await done)
        assert(response===await reply)
        assert.equal(request.method(),'POST')
        assert.deepEqual(request.postDataBuffer(),bytes)
        assert.equal(await request.headerValue('x-input'),'sent')
        assert.equal(response.status(),201)
        assert.deepEqual(await response.body(),bytes)
        assert.equal((await request.sizes()).requestBodySize,bytes.length)
        assert.equal((await request.sizes()).responseBodySize,bytes.length)
        assert(request.timing().startTime>0)
        assert(request.timing().connectStart<60000)
        assert(request.timing().responseEnd>=request.timing().responseStart)
        assert((await a.requests()).includes(request))
        const error=a.waitForEvent('requestfailed',r=>r.url()===base+'/broken')
        await a.evaluate(()=>fetch('/broken').then(()=>true,()=>false))
        assert((await error).failure()?.errorText)
        assert.equal(await (await error).response(),null)
        const socket=a.waitForEvent('websocket')
        await a.evaluate(url=>{window.ws=new WebSocket(url)},base.replace('http:','ws:')+'/ws')
        const ws=await socket
        const sent=ws.waitForEvent('framesent')
        const received=ws.waitForEvent('framereceived')
        const closed=ws.waitForEvent('close')
        await a.evaluate(()=>{if(ws.readyState===1)ws.send('ok');else ws.onopen=()=>ws.send('ok')})
        assert.equal((await sent).payload,'ok')
        assert.deepEqual((await received).payload,bytes)
        await closed
        assert(ws.isClosed())
        const ref=await a.goto(base+'/from',{referer:base+'/source'})
        assert.equal(await ref.text(),base+'/source')
        await routes(a,base,events)
        // A fulfilled document has no local network address space in
        // Chromium. Test the real socket on a real same-origin document.
        await a.goto(base+'/socket')
        await socketRoutes(a,base.replace('http:','ws:'),bytes,upstreamClose.promise)
        assert.deepEqual(other,[])
    }finally{
        a.off('request',observe)
        b.context().off('request',foreign)
        server.close()
        server.closeAllConnections()
    }
}
// The callback can itself make a browser call. Its arguments retain
// their types and cycles. A page or context must never receive a call
// from the isolated peer attached to the same browser process.
async function bindings(a,b){
    const seen=[]
    const context=a.context()
    const wide=await context.exposeBinding('reportFromPage',async({context:source,page,frame},n,data)=>{
        assert(source===context && page===a)
        seen.push(frame)
        if(n<0)throw Error('negative argument')
        const title=await page.title()
        return {title,n:n+1n,data}
    })
    const local=await a.exposeFunction('localCallback',s=>s.toUpperCase())
    assert.equal(await b.evaluate(()=>typeof window.reportFromPage),'undefined')
    await a.goto('data:text/html,<title>Callbacks</title><iframe name="child" srcdoc="abc"></iframe>')
    const child=a.frame({name:'child'})
    assert(child)
    const value=await child.evaluate(async()=>{
        const item={bytes:new Uint8Array([0,254]),date:new Date(0)}
        item.self=item
        return await reportFromPage(1n,item)
    })
    assert.equal(value.title,'Callbacks')
    assert.equal(value.n,2n)
    assert(value.data.self===value.data)
    assert.deepEqual(value.data.bytes,new Uint8Array([0,254]))
    assert.deepEqual(value.data.date,new Date(0))
    assert(seen[0]===child)
    assert.deepEqual(await a.evaluate(()=>Promise.all(['a','b','c'].map(s=>localCallback(s)))),['A','B','C'])
    await assert.rejects(a.evaluate(()=>reportFromPage(-1n)),/negative argument/)
    assert(seen[1]===a.mainFrame())
    const x=await a.evaluate(async({call,n})=>[await call(n),Object.getOwnPropertyNames(window).filter(k=>k.startsWith('__pw_fn_'))],
        {call:num=>num+2,n:40},{exposeFunctions:true})
    assert.deepEqual(x,[42,[]])
    const input={n:4n,bytes:new Uint8Array([3])}
    input.self=input
    const script=await a.addInitScript(({run,arg})=>{window.fromInit=run(arg.self.n,arg.bytes[0])},
        {run:(n,m)=>n+BigInt(m),arg:input},{exposeFunctions:true})
    await a.goto('data:text/html,<title>Again</title>')
    assert(child.isDetached(), 'old subframe survived document replacement')
    assert.equal(a.frames().length,1)
    assert.equal(await a.evaluate(()=>window.fromInit),7n)
    await script.dispose()
    await local.dispose()
    await wide.dispose()
    assert.deepEqual(await a.evaluate(()=>[typeof window.reportFromPage,typeof window.localCallback]),['undefined','undefined'])
    await a.goto('data:text/html,<title>Clean</title>')
    assert.equal(await a.evaluate(()=>typeof window.fromInit),'undefined')
}
// Route handlers can wait on the same connection that is waiting on
// an evaluation or navigation. Never infer identity from the URL.
async function routes(page,base,events){
    const ctx=page.context()
    const calls=[]
    await ctx.route('**/layer',async route=>{
        calls.push(['context',route.request().headers()['x-page']??'none'])
        await route.fulfill({json:{layer:2}})
    })
    await page.route(/\/LAYER$/i,async route=>{
        calls.push(['page',route.request().frame()===page.mainFrame()])
        await route.fallback({headers:{...route.request().headers(),'x-page':'edited'}})
    },{times:1})
    await page.route('**/document',route=>route.fulfill({contentType:'text/html',status:202,body:'<title>Routed</title>'}))
    const doc=await page.goto(base+'/document')
    assert.equal(await page.title(),'Routed')
    assert.equal(doc.status(),202)
    const layers=await page.evaluate(async()=>[await (await fetch('/layer')).json(),await (await fetch('/layer')).json()])
    assert.deepEqual(layers,[{layer:2},{layer:2}])
    assert.deepEqual(calls,[['page',true],['context','edited'],['context','none']])
    const same=new Map()
    await page.route('**/same',async route=>{
        const req=route.request()
        const value=Number(await req.headerValue('x-num'))
        same.set(value,req)
        await route.fulfill({body:Buffer.from([value,255]),contentType:'application/octet-stream'})
    })
    const replies=await page.evaluate(()=>Promise.all([1,2,3,4].map(async n=>{
        const response=await fetch('/same',{headers:{'X-Num':String(n)}})
        return Array.from(new Uint8Array(await response.arrayBuffer()))
    })))
    assert.deepEqual(replies,[[1,255],[2,255],[3,255],[4,255]])
    assert.equal(same.size,4)
    for(const [n,req] of same){
        assert(events.includes(req))
        assert.deepEqual(await (await req.response()).body(),Buffer.from([n,255]))
    }
    await page.route('**/proxy',async route=>{
        const fetched=await route.fetch({url:base+'/echo',method:'POST',postData:Buffer.from([2,0,255,42])})
        await route.fulfill({response:fetched,status:203})
        await fetched.dispose()
    })
    assert.deepEqual(await page.evaluate(async()=>{
        const r=await fetch('/proxy')
        return [r.status,Array.from(new Uint8Array(await r.arrayBuffer()))]
    }),[203,[2,0,255,42]])
    await page.route('**/edit',route=>route.continue({url:base+'/changed',method:'POST',
        headers:{'x-keep':'kept'},postData:Buffer.from([5,0,255])}))
    assert.deepEqual(await page.evaluate(async()=>await (await fetch('/edit',{headers:{'X-Drop':'removed'}})).json()),
        ['POST','kept',null,'0500ff'])
    await page.route('**/abort',route=>route.abort('blockedbyclient'))
    assert.equal(await page.evaluate(()=>fetch('/abort').then(()=>true,()=>false)),false)
    await page.unrouteAll({behavior:'wait'})
    assert.deepEqual(await page.evaluate(async()=>await (await fetch('/layer')).json()),{layer:2})
    await ctx.unrouteAll()
    assert((await page.evaluate(async()=>(await fetch('/layer')).text())).includes('Network'))
}

// A route may send before setup finishes, or retain its half until a
// later command. Updating patterns keeps existing connections alive.
async function socketRoutes(page,origin,bytes,upstreamClose){
    const opened=[],closed=[]
    let retained
    await page.context().routeWebSocket('**/context',ws=>{
        ws.onMessage(data=>ws.send('context '+data))
    })
    await page.routeWebSocket('**/mock',async ws=>{
        opened.push([ws.url(),ws.protocols(),await page.title()])
        retained=ws
        ws.send('greeting')
        ws.onMessage(message=>ws.send(Buffer.from([...message,42])))
        ws.onClose((code,reason)=>closed.push([code,reason]))
    })
    const values=await page.evaluate(origin=>new Promise((resolve,reject)=>{
        const socket=window.mock=new WebSocket(origin+'/mock',['example','chat'])
        const values=[]
        socket.binaryType='arraybuffer'
        socket.onerror=()=>reject(Error('mock failed'))
        socket.onopen=()=>{values.push(socket.protocol);socket.send(new Uint8Array([1,0,255]))}
        socket.onmessage=e=>{
            values.push(typeof e.data==='string'?e.data:Array.from(new Uint8Array(e.data)))
            if(values.length===3)resolve(values)
        }
    }),origin)
    assert.deepEqual(opened,[[origin+'/mock',['example','chat'],'Network']])
    assert.deepEqual(values,['example','greeting',[1,0,255,42]])
    const observed=[]
    await page.routeWebSocket('**/ws',ws=>{
        const server=ws.connectToServer()
        ws.onMessage(data=>{observed.push(data);server.send('ok')})
        server.onMessage(data=>{observed.push(data);ws.send(Buffer.from([...data,12]))})
    })
    const native=await page.evaluate(origin=>new Promise((resolve,reject)=>{
        const socket=new WebSocket(origin+'/ws')
        socket.binaryType='arraybuffer'
        socket.onerror=()=>reject(Error('forward failed'))
        socket.onopen=()=>socket.send('request')
        let payload
        socket.onmessage=e=>payload=Array.from(new Uint8Array(e.data))
        socket.onclose=e=>resolve([payload,e.code])
    }),origin)
    assert.deepEqual(observed,['request',bytes])
    assert.deepEqual(native,[[...bytes,12],1000])
    // A forwarded close crosses the channel after the page has already
    // called close. Read the masked wire payload on the actual server.
    await page.routeWebSocket('**/forward-close',ws=>ws.connectToServer())
    await page.evaluate(origin=>new Promise((resolve,reject)=>{
        const socket=new WebSocket(origin+'/forward-close')
        socket.onerror=()=>reject(Error('close forwarding failed'))
        socket.onopen=()=>socket.close(3102,'goodbye')
        socket.onclose=()=>resolve(true)
    }),origin)
    assert.deepEqual(await upstreamClose,Buffer.from([12,30,...Buffer.from('goodbye')]))
    await page.evaluate(()=>{window.later=new Promise(resolve=>mock.onmessage=e=>resolve(e.data))})
    retained.send('retained')
    assert.equal(await page.evaluate(()=>window.later),'retained')
    await page.evaluate(()=>new Promise(resolve=>{
        mock.onclose=()=>resolve(true)
        mock.close(3123,'bye')
    }))
    assert.deepEqual(closed,[[3123,'bye']])
    const child=await page.context().newPage()
    await child.goto(origin.replace('ws:','http:')+'/child')
    const context=await child.evaluate(origin=>new Promise((resolve,reject)=>{
        const socket=new WebSocket(origin+'/context')
        socket.onopen=()=>socket.send('hello')
        socket.onmessage=e=>{resolve(e.data);socket.close()}
        socket.onerror=()=>reject(Error('context socket failed'))
    }),origin)
    assert.equal(context,'context hello')
    await child.close()
    await page.evaluate(origin=>new Promise(resolve=>{
        window.left=new WebSocket(origin+'/mock')
        left.onopen=()=>resolve(true)
    }),origin)
    // History navigation keeps the live document and all of its
    // connections. Only a document replacement retires this socket.
    await page.evaluate(()=>{
        history.pushState(null,'','#still-connected')
        window.afterHistory=new Promise(resolve=>left.onmessage=e=>resolve(e.data))
    })
    retained.send('after history')
    assert.equal(await page.evaluate(()=>afterHistory),'after history')
    assert.equal(closed.length,1)
    await page.reload()
    assert.equal(closed.length,2)
    retained.send('expired')
}

// Two clients share only the owner-published context. Replacing,
// removing or disconnecting one client's rules must preserve its peer's.
async function sharedRoutes(first){
    const page=await first.contexts()[0].newPage()
    const server=http.createServer((req,res)=>{
        res.setHeader('Content-Type','text/html')
        res.end('plain')
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    const origin='http://127.0.0.1:'+server.address().port
    try{
        for(let i=0;i<4;i++){
            await page.goto(origin+'/parent'+i)
            assert.equal(page.url(),origin+'/parent'+i)
        }
        const next=await connect()
        const sibling=next.contexts()[0].pages().find(p=>p.url()===page.url())
        assert(sibling)
        if(engine==='chromium'){
            await page.coverage.startJSCoverage()
            await sibling.coverage.startCSSCoverage()
            await assert.rejects(sibling.coverage.stopJSCoverage(),/another operation/)
            await assert.rejects(page.coverage.stopCSSCoverage(),/another operation/)
        }
        // Exposing a tab grants neither another connection's
        // recording handle nor its action captions and overlays.
        const overlays=()=>sibling.evaluate(()=>document.querySelectorAll('html>div[aria-hidden]').length)
        const baseline=await overlays()
        await page.screencast.showOverlay('<strong>first</strong>')
        const other=await sibling.screencast.showOverlay('<strong>second</strong>')
        assert.equal(await overlays(),baseline+2)
        await other.dispose()
        assert.equal(await overlays(),baseline+1)
        await page.screencast.showActions({cursor:'none',duration:10000})
        await sibling.screencast.hideActions()
        await page.evaluate(()=>document.body.innerHTML='<button>Test</button>')
        await page.getByRole('button').click()
        assert.equal(await overlays(),baseline+2)
        await page.screencast.hideActions()
        let observed=0
        await page.screencast.start({onFrame:()=>observed++})
        await sibling.screencast.stop()
        await assert.rejects(sibling.screencast.start({onFrame:()=>{}}),/already recording/)
        const previous=observed
        for(const color of ['red','green','blue']){
            await sibling.evaluate(color=>document.body.style.background=color,color)
            await sibling.waitForTimeout(150)
        }
        assert(observed>previous)
        // Publishing a page does not publish another controller's
        // trace. Only its original owner can export or stop it.
        await page.context().tracing.start()
        await assert.rejects(sibling.context().tracing.group('foreign'),/another controller/)
        await page.context().tracing.group('owned')
        await page.context().tracing.groupEnd()
        await page.context().tracing.stop()
        const read=()=>sibling.evaluate(async()=>(await fetch('/scope')).text())
        await page.route('**/scope',route=>route.fulfill({body:'first'}))
        await sibling.route('**/scope',route=>route.fallback())
        assert.equal(await read(),'first')
        await sibling.unrouteAll()
        assert.equal(await read(),'first')
        await sibling.route('**/scope',route=>route.fulfill({body:'second'}))
        // Two independent registrations see the same document. One
        // retiring client must leave the other's live socket usable.
        await page.routeWebSocket('**/left',ws=>ws.send('left'))
        await sibling.routeWebSocket('**/right',ws=>ws.onMessage(data=>ws.send('right:'+data)))
        const start=await sibling.evaluate(base=>Promise.all(['left','right'].map(path=>new Promise((resolve,reject)=>{
            const ws=window[path+'Socket']=new WebSocket(base+'/'+path)
            ws.onerror=()=>reject(Error('shared socket failed'))
            ws.onmessage=event=>resolve(event.data)
            if(path==='right')ws.onopen=()=>ws.send('first')
            else window.leftClosed=new Promise(done=>ws.onclose=event=>done(event.code))
        }))),origin.replace('http:','ws:'))
        assert.deepEqual(start,['left','right:first'])
        await first.close()
        assert.equal(await sibling.evaluate(()=>window.leftClosed),1001)
        if(engine==='chromium'){
            // Only the disconnected owner's collector is retired.
            await sibling.coverage.startJSCoverage()
            await sibling.coverage.stopJSCoverage()
            await sibling.coverage.stopCSSCoverage()
        }
        assert.equal(await overlays(),baseline)
        const replacement=await sibling.screencast.start({onFrame:()=>{}})
        await replacement.dispose()
        assert.equal(await sibling.evaluate(()=>new Promise(resolve=>{
            rightSocket.onmessage=event=>{rightSocket.close();resolve(event.data)}
            rightSocket.send('again')
        })),'right:again')
        assert.equal(await read(),'second')
        await sibling.unrouteAll()
        assert.equal(await read(),'plain')
        await sibling.close()
        await next.close()
    }finally{server.close()}
}

// The file belongs to the context. Closing its tab and consuming a
// second cursor must neither invalidate nor rewind an open stream.
async function downloads(context){
    const page=await context.newPage()
    const pending=page.waitForEvent('download',{timeout:7000})
    const size=640*1024+17
    await page.evaluate(size=>{
        const a=document.createElement('a')
        a.href=URL.createObjectURL(new Blob([Uint8Array.from({length:size},(_,i)=>i%251)]))
        a.download='example.bin'
        document.body.appendChild(a)
        a.click()
    },size)
    const item=await pending
    assert.equal(item.suggestedFilename(),'example.bin')
    assert.equal(item.page(),page)
    assert.equal(await item.failure(),null)
    await page.close()
    const expected=Buffer.from(Uint8Array.from({length:size},(_,i)=>i%251))
    const target=require('node:path').join(process.env.CH_PEER_DIR,'saved.bin')
    async function read(){
        const result=[]
        for await(const chunk of await item.createReadStream())result.push(chunk)
        assert.deepEqual(Buffer.concat(result),expected)
    }
    await Promise.all([read(),read(),item.saveAs(target)])
    assert.deepEqual(await require('node:fs/promises').readFile(target),expected)
    await item.delete()
    await assert.rejects(item.createReadStream())
}
async function uploads(page){
    const fs=require('node:fs/promises'),path=require('node:path')
    const folder=path.join(process.env.CH_PEER_DIR,'files')
    const first=path.join(folder,'one.bin')
    const second=path.join(folder,'deep','one.bin')
    await fs.mkdir(path.dirname(second),{recursive:true})
    await fs.writeFile(first,Buffer.from([1,2,255]))
    await fs.writeFile(second,Buffer.alloc(600000,7))
    await fs.utimes(first,1700000000,1700000000)
    await page.setContent('<input type=file multiple id=a><input type=file webkitdirectory id=d><div>Drop</div>')
    await page.setInputFiles('#a',[first,second])
    assert.deepEqual(await page.locator('#a').evaluate(async e=>{
        const [a,b]=e.files
        return [a.name,a.lastModified,Array.from(new Uint8Array(await a.arrayBuffer())),b.name,b.size]
    }),['one.bin',1700000000000,[1,2,255],'one.bin',600000])
    await page.setInputFiles('#d',folder)
    const paths=await page.locator('#d').evaluate(e=>Array.from(e.files,f=>f.webkitRelativePath).sort())
    assert.deepEqual(paths,['files/deep/one.bin','files/one.bin'])
    await page.evaluate(()=>{
        document.ondragover=e=>e.preventDefault()
        document.ondrop=e=>window.received=[e.dataTransfer.getData('text/plain'),e.dataTransfer.files[0].size]
    })
    await page.locator('div').drop({files:second,data:{'text/plain':'example'}})
    assert.deepEqual(await page.evaluate(()=>received),['example',600000])
    const choose=page.waitForEvent('filechooser')
    await page.locator('#a').click()
    const prompt=await choose
    assert(prompt.page()===page,'chooser page mismatch')
    assert.equal(prompt.isMultiple(),true)
    assert.equal(await prompt.element().getAttribute('id'),'a')
    await prompt.setFiles([second])
    assert.equal(await page.locator('#a').evaluate(e=>e.files[0].size),600000)
    await page.setContent('<iframe srcdoc="<input id=nested type=file>"></iframe>')
    const another=page.waitForEvent('filechooser')
    await page.frameLocator('iframe').locator('#nested').click()
    const child=await another
    assert.equal(child.isMultiple(),false)
    assert(await child.element().ownerFrame()===page.frames()[1],'chooser frame mismatch')
    await child.setFiles({name:'sample.txt',mimeType:'text/plain',buffer:Buffer.from('subframe')})
    assert.equal(await child.element().evaluate(e=>e.files[0].text()),'subframe')
}

// A handler may itself perform actions and must not receive a second
// callback while the original target is paused before dispatch.
async function locatorHandlers(context){
    const p=await context.newPage()
    const limit=engine==='webkit'?14000:6500
    p.setDefaultTimeout(limit)
    try{
        await p.setContent('<button id=pay>Pay</button><input disabled>'+
            '<aside hidden style="position:fixed;inset:0;z-index:1;background:silver"><button style="margin:70px">Dismiss</button></aside>')
        await p.evaluate(()=>{
            const panel=document.querySelector('aside'),pay=document.querySelector('#pay')
            window.down=window.hits=0
            window.show=()=>panel.hidden=false
            window.hide=()=>{panel.hidden=true;pay.hidden=false;document.querySelector('input').disabled=false}
            pay.onmouseover=()=>{if(window.block){window.block=false;window.show()}}
            pay.onmousedown=()=>window.down++
            pay.onclick=()=>window.hits++
            panel.querySelector('button').onclick=()=>setTimeout(window.hide,40)
        })
        const dismiss=p.getByRole('button',{name:'Dismiss'})
        const target=p.locator('#pay')
        let calls=0
        await p.addLocatorHandler(dismiss,async trigger=>{
            assert.equal(trigger,dismiss)
            calls++
            await trigger.click()
        })
        await p.mouse.move(400,250)
        await p.evaluate(()=>{window.block=true})
        await target.click()
        assert.deepEqual([calls,...await p.evaluate(()=>[down,hits])],[1,1,1])
        await p.evaluate(()=>{document.querySelector('#pay').hidden=true;setTimeout(show,140)})
        await target.waitFor()
        await p.evaluate(()=>{document.querySelector('input').disabled=true;setTimeout(show,140)})
        await p.locator('input').fill('accepted')
        await p.evaluate(()=>{document.querySelector('#pay').hidden=true;show()})
        const observed=await target._expect('to.be.visible',{timeout:limit,isNot:false})
        assert(observed.matches)
        assert.equal(calls,4)
        await p.evaluate(()=>show())
        await target.click({force:true})
        assert.equal(calls,4)
        await p.removeLocatorHandler(p.getByRole('button',{name:'Dismiss'}))
        await assert.rejects(target.click({timeout:250}))
        assert.equal(await p.evaluate(()=>down),1)
        await p.evaluate(()=>hide())
        let checks=0
        await p.addLocatorHandler(p.locator('body'),()=>{checks++},{noWaitAfter:true,times:2})
        for(let i=0;i<3;i++)await target.click()
        assert.deepEqual([checks,...await p.evaluate(()=>[down,hits])],[2,4,4])
        let resume,enter
        const ready=new Promise(done=>enter=done)
        const wait=new Promise(done=>resume=done)
        await p.addLocatorHandler(dismiss,async()=>{enter();await wait},{times:1})
        await p.evaluate(()=>show())
        const pending=target.click({timeout:900}).then(()=>false,()=>true)
        assert.equal(await Promise.race([ready.then(()=>true),pending.then(()=>false)]),true)
        assert(await pending)
        resume()
        await p.evaluate(()=>hide())
        await target.click()
        assert.equal(await p.evaluate(()=>down),5)
    }finally{
        await p.close()
    }
}

// The official client validates the returned entry shape. The two
// collectors on one tab have independent recording lifetimes.
// Two clients share one process, each with its own discovery filter.
// A pending protocol call can depend on another message on the same
// channel, including while a page-level request is running.
async function cdpSessions(first,second,left,right){
    if(engine!=='chromium')return
    const page=await left.newPage()
    const other=await right.newPage()
    try{
        await page.goto('data:text/html,<title>CDP left</title><iframe></iframe>')
        await other.goto('data:text/html,<title>CDP right</title>')
        const browser=await first.newBrowserCDPSession()
        const peer=await second.newBrowserCDPSession()
        assert.match((await browser.send('Browser.getVersion')).product,/Chrom/)
        if(mode!=='official'){
            const created=[]
            browser.on('Target.targetCreated',e=>created.push(e.targetInfo))
            await browser.send('Target.setDiscoverTargets',{discover:true})
            const ids=async c=>(await c.send('Target.getBrowserContexts')).browserContextIds
            const own=await ids(browser)
            const foreign=await ids(peer)
            assert.equal(own.length,1)
            assert.equal(foreign.length,1)
            assert.notEqual(own[0],foreign[0])
            const checkTargets=(entries,expected)=>{
                assert.deepEqual(entries.filter(t=>t.type==='page').map(t=>t.browserContextId).sort(),[...expected].sort(),JSON.stringify(entries.map(t=>[t.type,t.url,t.browserContextId])))
                assert(entries.every(t=>expected.includes(t.browserContextId)))
            }
            checkTargets((await browser.send('Target.getTargets')).targetInfos,own)
            checkTargets(created,own)
            const extra=await first.newContext()
            await extra.newPage()
            await other.reload()
            assert.equal((await ids(browser)).length,2)
            checkTargets(created,await ids(browser))
            assert(!created.some(t=>foreign.includes(t.browserContextId)))
            await extra.close()
            assert.deepEqual(await ids(browser),own)
            await assert.rejects(browser.send('Target.createBrowserContext'),/Unsupported CDP/)
            await assert.rejects(left.newCDPSession(other),/context|connection/i)
        }
        const session=await left.newCDPSession(page)
        const frame=await left.newCDPSession(page.mainFrame())
        await assert.rejects(left.newCDPSession(page.frames()[1]),/separate CDP session/)
        const log=once(session,'Runtime.consoleAPICalled')
        await session.send('Runtime.enable')
        const pending=session.send('Runtime.evaluate',{
            expression:'new Promise(ok=>{window.done=ok;console.log("awaiting")})',
            awaitPromise:true,returnByValue:true
        })
        assert.equal((await log)[0].args[0].value,'awaiting')
        await frame.send('Runtime.evaluate',{expression:'window.done(42)'})
        assert.equal((await pending).result.value,42)
        const detached=once(frame,'close')
        await frame.detach()
        await detached
        await assert.rejects(frame.send('Runtime.enable'),/closed|detached/i)
        assert.equal((await session.send('Runtime.evaluate',{expression:'document.title'})).result.value,'CDP left')
        const closed=once(session,'close')
        await page.close()
        await closed
        await assert.rejects(session.send('Runtime.enable'),/closed|detached/i)
        await browser.detach()
        await peer.detach()
    }finally{
        await page.close()
        await other.close()
    }
}

async function coverage(context){
    if(engine!=='chromium')return
    const page=await context.newPage()
    try{
        await page.setContent('<body>Coverage</body>')
        const coverage=page.coverage
        await coverage.startJSCoverage({resetOnNavigation:false,reportAnonymousScripts:true})
        await coverage.startCSSCoverage()
        await page.evaluate(()=>{
            const style=document.createElement("style")
            style.textContent="body{margin:7px} .absent{margin:9px} /*# sourceURL=sample.css */"
            document.head.append(style)
            document.body.offsetHeight
            eval("function visited(x){if(x)return 9;return 0} visited(1)\n//# sourceURL=sample.js")
            eval("function anonymousSample(){return 8} anonymousSample()")
        })
        const scripts=await coverage.stopJSCoverage()
        await page.evaluate(()=>{document.body.className="later"})
        const styles=await coverage.stopCSSCoverage()
        const sample=scripts.find(r=>r.url==="sample.js")
        const fn=sample?.functions.find(f=>f.functionName==="visited")
        const css=styles.find(r=>r.url==="sample.css")
        const report=[!!sample?.scriptId,!!sample?.source?.includes("visited(1)"),fn?.isBlockCoverage,
                fn?.ranges.map(r=>r.count),scripts.some(s=>!s.url && s.source?.includes("function anonymousSample()")),
                css?.ranges.map(r=>css.text.slice(r.start,r.end))]
        assert.deepEqual(report,[true,true,true,[1,0],true,["body{margin:7px}"]])
        await coverage.startJSCoverage()
        await assert.rejects(coverage.startJSCoverage(),/already started/)
        await coverage.stopJSCoverage()
        await assert.rejects(coverage.stopJSCoverage(),/not running/)
    }finally{
        await page.close()
    }
}

// A successful command only requests unload. The dialog and any
// eventual close arrive as separate events on the original page.
async function unload(context){
    const page=await context.newPage()
    page.setDefaultTimeout(11000)
    try{
        await page.setContent('<button>Stay</button>')
        const button=await page.locator('button').elementHandle()
        await page.evaluate(()=>{window.onbeforeunload=e=>{
            e.preventDefault()
            e.returnValue='Leave?'
            return 'Leave?'
        }})
        let closed=0
        page.on('close',()=>closed++)
        for(const accept of [false,true]){
            await button.click()
            const [dialog]=await Promise.all([page.waitForEvent('dialog'),page.close({runBeforeUnload:true})])
            assert.equal(dialog.type(),'beforeunload')
            assert.equal(dialog.page(),page)
            assert.equal(dialog.defaultValue(),'')
            assert(!page.isClosed())
            if(accept){
                await Promise.all([page.waitForEvent('close'),dialog.accept()])
            }else{
                await dialog.dismiss()
                assert.equal(closed,0)
                assert.equal(await button.textContent(),'Stay')
            }
        }
        assert(page.isClosed())
        assert.equal(closed,1)
        const blank=await context.newPage()
        await Promise.all([blank.waitForEvent('close',{timeout:10000}),blank.close({runBeforeUnload:true})])
    }finally{
        await page.close()
    }
}

// Use the official wire client so return values, error details and
// cancellation are all checked through its protocol validators.
// Use a loopback document because modelContext requires a secure origin.
// Test same-name tools independently and ensure child lookups never
// fall through to the main frame after a navigation.
async function webmcp(context){
    const p=await context.newPage()
    try{
        if(engine==='webkit'){
            await assert.rejects(p.webmcp.tools(),/not supported in WebKit/)
            return
        }
        await p.route('http://127.0.0.1/model',route=>route.fulfill({contentType:'text/html',
            body:'<iframe name="child" srcdoc="<main>child</main>"></iframe>'}))
        await p.goto('http://127.0.0.1/model')
        const child=p.frame({name:'child'})
        const events=[]
        const register=label=>(document.modelContext??navigator.modelContext).registerTool({
            name:'pick',description:label,annotations:{readOnlyHint:true},
            inputSchema:{type:'object',properties:{text:{type:'string'}}},
            execute:async input=>({content:[{type:'text',text:label+'/'+input.text}]})
        })
        p.webmcp.on('toolsupdated',()=>events.push('outer'))
        child.webmcp.on('toolsupdated',()=>events.push('inner'))
        await p.evaluate(register,'outer')
        if(engine==='chromium')await child.evaluate(register,'inner')
        const available=await p.webmcp.tools()
        assert.equal(available.length,1)
        assert.equal(available[0].description,'outer')
        assert(available[0].annotations.readOnly)
        assert.equal(available[0].inputSchema.properties.text.type,'string')
        const data={text:'line\n"quoted"'}
        assert.equal((await p.webmcp.callTool('pick',data)).content[0].text,'outer/'+data.text)
        if(engine==='chromium'){
            assert.deepEqual(events,['outer','inner'])
            assert.equal((await child.webmcp.callTool('pick',data)).content[0].text,'inner/'+data.text)
        }else{
            assert.deepEqual(await child.webmcp.tools(),[])
            await assert.rejects(child.webmcp.callTool('pick',data),/No WebMCP tool named/)
        }
        await p.reload()
        assert.deepEqual(await p.webmcp.tools(),[])
        await assert.rejects(p.webmcp.callTool('pick',data),/No WebMCP tool named/)
    }finally{await p.close()}
}

async function assertions(page){
    await page.setContent('<title>Client   title</title><style>#save::before{color:rgb(7,12,55);content:""}</style>'+
        '<main><button id=save data-key="pay" class="hot active" aria-description="Submit order">Pay</button>'+
        '<button disabled class=active>Later</button></main><input type=checkbox>'+
        '<input id=name readonly value="Kim"><input id=empty required aria-errormessage=error><p id=error>Required</p>'+
        '<select multiple><option selected value=a>A</option><option selected value=b>B</option></select>'+
        '<iframe style="visibility:hidden" srcdoc="<button>Frame</button>"></iframe>')
    const save=page.locator('#save'),buttons=page.locator('main button'),frame=page.mainFrame()
    const strings=(...items)=>({expectedText:items.map(string=>({string,normalizeWhiteSpace:true}))})
    const test=async (target,expression,params={})=>{
        const row=await target._expect(expression,{timeout:1800,isNot:false,...params})
        assert.equal(row.matches,!params.isNot,expression+' '+JSON.stringify(row,(_,v)=>typeof v==='bigint'?String(v):v))
    }
    await test(frame,'to.have.title',strings('Client title'))
    await test(frame,'to.have.url',{expectedText:[{regexSource:'.+'}]})
    await test(buttons,'to.have.count',{expectedNumber:2})
    await test(buttons,'to.have.text.array',strings('Pay','Later'))
    await test(buttons,'to.contain.text.array',{expectedText:[{string:'ate',matchSubstring:true}]})
    await test(buttons,'to.have.class.array',strings('hot active','active'))
    await test(buttons,'to.contain.class.array',strings('active hot','active'))
    await test(save,'to.have.text',{expectedText:[{regexSource:'^pay$',regexFlags:'g',ignoreCase:true}],useInnerText:true})
    await test(save,'to.have.id',strings('save'))
    await test(save,'to.have.role',strings('button'))
    await test(save,'to.have.attribute',{expressionArg:'data-key'})
    await test(save,'to.have.attribute.value',{expressionArg:'data-key',...strings('pay')})
    await test(save,'to.have.class',strings('hot active'))
    await test(save,'to.contain.class',strings('active hot'))
    await test(save,'to.have.css',{expressionArg:'color',pseudo:'before',...strings('rgb(7, 12, 55)')})
    await test(page.locator('by-key=pay'),'to.have.accessible.name',strings('Pay'))
    await test(page.locator('isolated=button').first(),'to.have.accessible.description',strings('Submit order'))
    await test(page.locator('#empty'),'to.have.accessible.error.message',strings('Required'))
    await test(page.locator('select'),'to.have.values',strings('a','b'))
    await test(page.locator('#name'),'to.have.value',strings('Kim'))
    await test(page.locator('#name'),'to.be.readonly')
    await test(page.locator('#empty'),'to.be.editable')
    await test(page.locator('#empty'),'to.be.empty')
    await test(buttons.last(),'to.be.disabled')
    await test(save,'to.be.enabled')
    await test(save,'to.be.visible',{timeout:1})
    await test(save,'to.be.in.viewport',{expectedNumber:0.8})
    await test(save,'to.be.attached')
    await save.focus()
    await test(save,'to.be.focused')
    const box=page.locator('[type=checkbox]')
    await test(box,'to.be.checked',{expectedValue:{checked:false}})
    await box.evaluate(el=>{el.indeterminate=true;el.extra={n:3n,at:new Date(12345),arr:[undefined,NaN]}})
    await test(box,'to.be.checked',{expectedValue:{indeterminate:true}})
    await test(box,'to.have.property',{expressionArg:'extra',expectedValue:{at:new Date(12345),n:3n,arr:[undefined,NaN]}})
    await test(box,'to.have.property',{expressionArg:'extra.n',expectedValue:3n})
    await test(box,'to.have.property',{expressionArg:'doesNotExist',expectedValue:undefined})
    await test(page.locator('main'),'to.match.aria',{expectedValue:'- button "Pay"\n- button "Later" [disabled]'})
    const child=page.frameLocator('iframe').locator('button')
    await test(child,'to.have.text',strings('Frame'))
    await test(child,'to.be.hidden')
    await page.locator('iframe').evaluate(el=>el.style.visibility='visible')
    await test(child,'to.be.visible')
    // The locator overload returns void. Replace the node while the
    // first probe runs, and then resolve the same selector in the frame.
    assert.equal(await child.visible().waitForFunction(async(el,expected)=>{
        if(el.dataset.status===expected)return {done:true}
        el.outerHTML='<button data-status="ready">Frame</button>'
        return false
    },'ready',{timeout:3000}),undefined)
    await assert.rejects(child.waitForFunction(()=>{throw Error('predicate rejected')},null,{timeout:1500}),/predicate rejected/)
    const stop=new AbortController()
    const waiting=child.waitForFunction(()=>new Promise(()=>{}),null,{timeout:5000,signal:stop.signal})
    const cancelled=assert.rejects(waiting,/abort|stop predicate/i)
    await page.title()
    stop.abort('stop predicate')
    await cancelled
    assert.equal(await child.textContent(),'Frame')
    const absent=page.locator('#missing')
    await test(absent,'to.be.hidden',{timeout:1})
    await test(absent,'to.be.detached')
    await test(absent,'to.be.attached',{isNot:true})
    await test(absent,'to.be.visible',{isNot:true})
    await test(absent,'to.have.text.array',strings())
    await test(page.frameLocator('#none').locator('button'),'to.have.count',{expectedNumber:0})
    const missing=await absent._expect('to.have.text',{isNot:true,timeout:70,...strings('gone')})
    assert(missing.matches&&missing.timedOut&&!missing.received?.value)
    const strict=await buttons._expect('to.have.text',{isNot:false,timeout:1800,...strings('Pay')})
    assert.match(strict.errorMessage,/strict/i)
    const mismatch=await buttons._expect('to.have.text.array',{isNot:false,timeout:80,...strings('No')})
    assert(!mismatch.matches && mismatch.timedOut && mismatch.log.length)
    assert.deepEqual(mismatch.received.value,['Pay','Later'])
    const wrong=await save._expect('to.have.id',{isNot:false,timeout:70,...strings('no')})
    assert.equal(wrong.received.value,'save')
    assert.match(wrong.received.ariaSnapshot,/button "Pay"/)
    const snapshot=await save._expect('to.match.aria',{isNot:false,timeout:70,expectedValue:'- link "Pay"'})
    assert.match(snapshot.received.value.raw,/button "Pay"/)
    await save.evaluate(el=>el.textContent="Pay (order 4356)")
    const suggestion=await save._expect('to.match.aria',{isNot:false,timeout:100,expectedValue:'- link'})
    assert(suggestion.received.value.regex.includes('order \\d+'))
    await save.evaluate(el=>el.textContent="Pay (order 6901)")
    await test(save,'to.match.aria',{expectedValue:suggestion.received.value.regex})
    await save.evaluate(el=>el.textContent="Pay")
    // A pending assertion must not block a command on the same channel.
    const later=test(absent,'to.have.text',strings('Now'))
    await page.evaluate(()=>{const el=document.createElement('p');el.id='missing';el.textContent='Now';document.body.append(el)})
    await later
    const controller=new AbortController()
    const pending=absent._expect('to.be.hidden',{isNot:false,timeout:20000,signal:controller.signal})
    await page.title()
    controller.abort('stop this assertion')
    const stopped=await pending
    assert(!stopped.matches && !stopped.timedOut)
    assert.match(stopped.log.join(' '),/aborted.*stop this assertion/i)
    assert.equal(await save.textContent(),'Pay')
}

// A disconnected client loses its handles, but a compatible checkout
// preserves the presence of a single tab. Exercise the old partition
// through real storage APIs, independently of the server's snapshot.
async function reuse(first,second){
    const server=http.createServer((req,res)=>{
        res.setHeader('Content-Type','text/html')
        res.end('<title>Fixture</title>')
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    const origin='http://127.0.0.1:'+server.address().port
    const sibling=await first.newPage()
    const foreign=await second.newPage()
    try{
        const ctx=await first._newContextForReuse({viewport:{width:620,height:420},userAgent:'one'})
        const page=await ctx.newPage()
        await ctx.newPage()
        await ctx.addInitScript(()=>window.oldScript=true)
        await ctx.exposeBinding('oldBinding',()=>42)
        await Promise.all([page.goto(origin),sibling.goto(origin),foreign.goto(origin)])
        for(const p of [sibling,foreign])
            await p.evaluate(()=>{localStorage.kept='yes';document.cookie='kept=yes'})
        assert.equal(await page.evaluate(()=>window.oldScript&&window.oldBinding()),42)
        await page.evaluate(async()=>{
            localStorage.stale='1'
            sessionStorage.stale='2'
            document.cookie='oldCookie=3'
            await new Promise((ok,no)=>{
                const open=indexedDB.open('oldDB',1)
                open.onupgradeneeded=()=>open.result.createObjectStore('store')
                open.onsuccess=()=>{open.result.close();ok()}
                open.onerror=()=>no(open.error)
            })
        })
        const debuggerSession=engine==='chromium'&&mode!=='official'?await ctx.newCDPSession(page):null
        const old=await page.evaluateHandle(()=>({a:1}))
        const pending=page.locator('#absent').click({timeout:20000}).then(()=>false,()=>true)
        const other=sibling.locator('#later').textContent({timeout:20000})
        await page.title()
        await first._disconnectFromReusedContext('test boundary')
        assert.equal(await pending,true)
        assert.equal(page.isClosed(),true)
        await sibling.setContent('<span id=later>unaffected</span>')
        assert.equal(await other,'unaffected')
        const next=await first._newContextForReuse({viewport:{width:720,height:500},userAgent:'two'})
        assert.equal(next.pages().length,1)
        const [clean]=next.pages()
        assert.equal(clean.url(),'about:blank')
        assert.notEqual(clean,page)
        if(debuggerSession)await assert.rejects(debuggerSession.send('Runtime.enable'),/closed|detached/i)
        await assert.rejects(old.jsonValue())
        await clean.goto(origin)
        assert.deepEqual(await clean.evaluate(async()=>[
            innerWidth,navigator.userAgent,localStorage.length,sessionStorage.length,
            document.cookie,(await indexedDB.databases()).map(d=>d.name),
            typeof window.oldBinding,typeof window.oldScript
        ]),[720,'two',0,0,'',[],'undefined','undefined'])
        for(const p of [sibling,foreign])
            assert.deepEqual(await p.evaluate(()=>[localStorage.kept,document.cookie]),['yes','kept=yes'])
        if(mode!=='official'){
            // Reset even settings installed after creation. Do not
            // allow pending input, callbacks or a clock to reach a new
            // checkout on this connection.
            await next.clock.setFixedTime(new Date('2010-01-02T00:00:00Z'))
            await next.grantPermissions(['geolocation'],{origin})
            await next.setGeolocation({latitude:1,longitude:2})
            await next.route('**/blocked',route=>route.fulfill({body:'old'}))
            await clean.keyboard.down('Shift')
            await next.setOffline(true)
            await first._disconnectFromReusedContext('updated settings')
            const reset=await first._newContextForReuse()
            const [blank]=reset.pages()
            await blank.goto(origin+'/blocked',{timeout:10000})
            assert.equal(await blank.title(),'Fixture')
            assert.equal(await blank.evaluate(()=>new Date().getUTCFullYear()!==2010),true)
            assert.equal(await blank.evaluate(()=>navigator.onLine),true)
            assert.notEqual(await blank.evaluate(()=>navigator.userAgent),'two')
            await blank.evaluate(()=>window.onkeydown=event=>window.shift=event.shiftKey)
            await blank.keyboard.press('a')
            assert.equal(await blank.evaluate(()=>window.shift),false)
            const child=http.createServer((req,res)=>{
                res.setHeader('Content-Type','text/html')
                res.end('<title>Child</title>')
            })
            child.listen(0,'127.0.0.1')
            await once(child,'listening')
            try{
                const url='http://127.0.0.1:'+child.address().port+'/'
                await blank.setContent('<iframe src="'+url+'"></iframe>')
                await blank.frames()[1].evaluate(()=>localStorage.left='first')
                await blank.evaluate(()=>document.querySelector('iframe').remove())
                await first._disconnectFromReusedContext('detached child')
                const fresh=await first._newContextForReuse()
                const [tab]=fresh.pages()
                await tab.goto(origin)
                await tab.setContent('<iframe src="'+url+'"></iframe>')
                assert.equal(await tab.frames()[1].evaluate(()=>localStorage.left),undefined)
            }finally{
                child.close()
                child.closeAllConnections()
            }
        }
        await first._disconnectFromReusedContext('change config')
        const replaced=await first._newContextForReuse({locale:'de-DE'})
        assert.deepEqual(replaced.pages(),[])
        await replaced.close()
    }finally{
        await sibling.close()
        await foreign.close()
        server.close()
        server.closeAllConnections()
    }
}
// The client writes all files, including sidecar bodies. A server may
// have a different filesystem. Replay after stopping the test site to
// verify the archive actually contains the requested bytes.
async function videos(first,second){
    const fs=require('node:fs/promises')
    const path=require('node:path')
    const file=name=>path.join(process.env.CH_PEER_DIR,name)
    const context=await first.newContext({viewport:{width:640,height:480},
        recordVideo:{dir:file('movies'),size:{width:240,height:180},fps:15}})
    const page=await context.newPage()
    const movie=page.video()
    assert(movie)
    await assert.rejects(movie.path(),/saveAs/)
    const pending=movie.saveAs(file('early.webm'))
    // Report the triggering command if an assertion closes the browser
    // before we reach the corresponding await below.
    pending.catch(()=>{})
    // Closing this page and its enclosing context must remain possible
    // while the first stream waits for the final encoded frame.
    await page.setContent('<body style="background:blue">first</body>')
    await page.waitForTimeout(230)
    await page.evaluate(()=>document.body.style.background='red')
    const other=await context.newPage()
    const next=other.video()
    await other.setContent('<body style="background:green">second</body>')
    assert.equal(second.contexts().length,0)
    await page.close()
    await pending
    // An unload request may detach the target before the protocol
    // acknowledges it. The artifact still belongs to this context.
    const brief=await context.newPage()
    const clip=brief.video()
    await Promise.all([brief.waitForEvent('close',{timeout:12000}),brief.close({runBeforeUnload:true})])
    await clip.saveAs(file('brief.webm'))
    assert.equal((await fs.readFile(file('brief.webm'))).readUInt32BE(),0x1a45dfa3)
    await clip.delete()
    await context.close()
    await Promise.all([movie.saveAs(file('late.webm')),next.saveAs(file('other.webm'))])
    const a=await fs.readFile(file('early.webm')),b=await fs.readFile(file('other.webm'))
    assert.equal(a.readUInt32BE(),0x1a45dfa3)
    assert.equal(b.readUInt32BE(),0x1a45dfa3)
    assert(a.equals(await fs.readFile(file('late.webm'))))
    assert(!a.equals(b))
    await Promise.all([movie.delete(),next.delete()])
    assert(a.equals(await fs.readFile(file('early.webm'))))
}

// Use the official client's assertion entry point so that malformed
// binary error details, cancellation and frame identity are observable.
async function screenshotAssertions(first){
    const ctx=await first.newContext({viewport:{width:180,height:120}})
    const page=await ctx.newPage()
    const check=options=>page._expectScreenshot({timeout:engine==='webkit'?10000:4000,...options})
    const png=(bytes,w,h)=>{
        assert(Buffer.isBuffer(bytes)&&bytes.toString('ascii',1,4)==='PNG')
        assert.deepEqual([bytes.readUInt32BE(16),bytes.readUInt32BE(20)],[w,h])
    }
    const success=async options=>{
        const r=await check(options)
        assert.equal(r.errorMessage,undefined)
        assert.equal(r.actual,undefined)
    }
    try{
        await page.setContent('<style>body{margin:0;background:white}div{width:40px;height:20px;background:black}</style><div></div><span></span>')
        const locator=page.locator('div')
        const {actual:expected}=await check({})
        png(expected,180,120)
        await success({expected})
        const webp=await check({type:'webp',locator})
        assert.equal(webp.actual?.toString('ascii',8,12),'WEBP',webp.errorMessage)
        await success({type:'webp',expected:webp.actual,locator})
        const masked=await check({mask:[locator]})
        await locator.evaluate(el=>el.style.background='red')
        await success({expected,isNot:true})
        await success({expected:masked.actual,mask:[locator]})
        await success({expected,maxDiffPixels:800,maxDiffPixelRatio:0.04})
        // A small change on a flat area is below the default YIQ
        // threshold but above the perceptual threshold. The first and
        // last row and column exercise padding around the SSIM window.
        await locator.evaluate(el=>el.style.background='rgb(10,10,10)')
        await success({expected})
        const noticeable=await check({expected,comparator:'ssim-cie94',threshold:1})
        assert.match(noticeable.errorMessage,/684 pixels \(ratio 0\.04/)
        png(noticeable.diff,180,120)
        await success({expected,comparator:'ssim-cie94',maxDiffPixels:800})
        await locator.evaluate(el=>el.style.background='red')
        const failure=await check({expected,maxDiffPixels:800,maxDiffPixelRatio:0.03})
        assert.match(failure.errorMessage,/800 pixels/)
        assert.equal(failure.timedOut,false)
        assert(failure.log.length)
        png(failure.diff,180,120)
        png(failure.actual,180,120)
        const size=await check({expected,locator})
        assert.match(size.errorMessage,/180px by 120px/)
        png(size.actual,40,20)
        png(size.diff,180,120)
        const same=await check({expected:failure.actual,isNot:true,timeout:350})
        assert(same.errorMessage&&same.timedOut)
        await assert.rejects(check({locator:page.locator('div,span'),timeout:1200}),/strict/i)
        // Resolution is repeated inside the frame, including masks.
        await page.setContent('<iframe style="width:120px;height:72px;border:0" srcdoc="<main style=background:red;width:50px;height:30px></main>"></iframe>')
        const frame=page.frameLocator('iframe').locator('main')
        const inner=await check({locator:frame,mask:[frame]})
        png(inner.actual,50,30)
        await frame.evaluate(e=>e.style.background='green')
        assert.equal(await (await frame.normalize()).evaluate(e=>e.tagName),'MAIN')
        const element=await frame.elementHandle()
        const child=page.frames()[1]
        assert.equal(await element.ownerFrame(),child)
        const owner=await child.frameElement()
        assert.equal(await owner.ownerFrame(),page.mainFrame())
        assert.equal(await owner.contentFrame(),child)
        assert.equal(await page.evaluate(el=>el.tagName,element),'MAIN')
        const data=await child.evaluateHandle(()=>({key:1}))
        await assert.rejects(page.evaluate(obj=>obj.key,data),/frame|context|adopt|handle/i)
        await data.dispose()
        assert.equal(await child.evaluate(el=>el.tagName,element),'MAIN')
        await Promise.all([owner.dispose(),element.dispose()])
        await success({locator:frame,mask:[frame],expected:inner.actual})
        const direct=page.frames()[1].locator('main')
        await success({locator:direct,mask:[direct],expected:inner.actual})
        if(mode!=='official'){
            const other=await ctx.newPage()
            try{
                const foreign=await other.locator('body').elementHandle()
                await assert.rejects(page.evaluate(el=>el.tagName,foreign),/context|page/i)
                await foreign.dispose()
                for(const opt of [{locator:other.locator('body')},{mask:[other.locator('body')]}]){
                    assert.match((await check(opt)).errorMessage,/another page/)
                }
            }finally{await other.close()}
        }
        // A pending assertion must leave the connection available for a
        // cancellation and restore capture state for the next command.
        const controller=new AbortController()
        const pending=check({locator:page.locator('missing'),signal:controller.signal,timeout:20000})
        await page.title()
        controller.abort('stop pending screenshot')
        const stopped=await pending
        assert.match(stopped.errorMessage,/stop pending screenshot/i)
        assert.equal(await direct.count(),1)
        await page.setContent('<style>body{margin:0}</style><canvas width=180 height=110></canvas>')
        await page.evaluate(()=>{
            const g=document.querySelector('canvas').getContext('2d')
            let n=0
            function draw(){
                // Each frame has a distinct binary counter, so no two
                // frames in the assertion window draw the same bitmap.
                ++n
                for(let i=0;i<16;i++){
                    g.fillStyle=n&(1<<i)?'black':'white'
                    g.fillRect(i*10,0,10,110)
                }
                window.nextFrame=requestAnimationFrame(draw)
            }
            draw()
        })
        const changing=await check({timeout:1200})
        assert(changing.timedOut,changing.errorMessage)
        assert.match(changing.errorMessage,/stable screenshot/)
        png(changing.actual,180,120)
        png(changing.previous,180,120)
        png(changing.diff,180,120)
        const settling=check({})
        await page.waitForTimeout(160)
        await page.evaluate(()=>cancelAnimationFrame(window.nextFrame))
        const settled=await settling
        png(settled.actual,180,120)
        await success({expected:settled.actual})
    }finally{await ctx.close()}
}

async function screencasts(first){
    const fs=require('node:fs/promises')
    const path=require('node:path')
    const file=name=>path.join(process.env.CH_PEER_DIR,name)
    const context=await first.newContext({viewport:{width:640,height:480}})
    const page=await context.newPage()
    await page.setContent('<title>live</title><button>Paint</button>')
    const cast=page.screencast
    const frames=[]
    let active=0,max=0
    const overlay=await cast.showOverlay('<b>Note</b>')
    await cast.hideOverlays()
    await cast.showOverlays()
    await overlay.dispose()
    await cast.showChapter('Demo',{duration:45,description:'Screencast'})
    const labels=await cast.showActions({duration:300,position:'top',fontSize:21,cursor:'none'})
    const capture=await cast.start({path:file('live.webm'),size:{width:320,height:240},fps:15,
        onFrame:async frame=>{
            max=Math.max(++active,max)
            frames.push([frame.data[0],frame.data[1],frame.viewportWidth,frame.viewportHeight,frame.timestamp])
            // An outstanding ack must not block a nested action.
            if(frames.length===1)assert.equal(await page.title(),'live')
            await page.waitForTimeout(45)
            --active
        }})
    await page.locator('button').click()
    for(const color of ['red','green','blue']){
        await page.evaluate(color=>document.body.style.background=color,color)
        await page.waitForTimeout(180)
    }
    await capture.dispose()
    await labels.dispose()
    assert.equal(max,1)
    assert(frames.length>=2,JSON.stringify(frames))
    assert(frames.every(([a,b,w,h,ts])=>a===255 && b===216 && w===640 && h===480 && ts>0),JSON.stringify(frames))
    const bytes=await fs.readFile(file('live.webm'))
    assert.equal(bytes.readUInt32BE(),0x1a45dfa3)
    let seen=0
    const again=await cast.start({onFrame:()=>seen++})
    await page.evaluate(()=>document.body.style.background='purple')
    await page.waitForTimeout(260)
    await again.dispose()
    assert(seen>0)
    if(mode!=='official'){
        const mp4=await cast.start({path:file('live.mp4'),size:{width:320,height:240},fps:12})
        await page.evaluate(()=>document.body.style.background='blue')
        await page.waitForTimeout(180)
        await mp4.dispose()
        const movie=await fs.readFile(file('live.mp4'))
        assert.equal(movie.subarray(4,8).toString(),'ftyp')
        if(engine==='chromium'){
            const decoded=await page.evaluate(async data=>{
                const video=document.createElement('video')
                video.muted=true
                video.src='data:video/mp4;base64,'+data
                await new Promise((yes,no)=>{
                    video.onloadeddata=yes
                    video.onerror=()=>no(new Error(video.error.message))
                })
                return [video.videoWidth,video.videoHeight]
            },movie.toString('base64'))
            assert.deepEqual(decoded,[320,240])
        }
    }
    await context.close()
}

async function recordings(first,second){
    const fs=require('node:fs/promises')
    const path=require('node:path')
    const file=name=>path.join(process.env.CH_PEER_DIR,name)
    const server=http.createServer((req,res)=>{
        res.setHeader('Content-Type','text/html; charset=utf-8')
        res.end('<title>'+req.url.slice(1)+'</title><button>Press</button>')
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    const base='http://127.0.0.1:'+server.address().port
    const archive=file('channel.har.zip')
    const recorded=file('route.har')
    const context=await first.newContext({recordHar:{path:archive,urlFilter:'**/recorded'}})
    const page=await context.newPage()
    const extra=await context.newPage()
    const foreign=await second.newPage()
    try{
        await context.tracing.start({screenshots:true,snapshots:true,name:'channel',title:'First'})
        await context.tracing.startHar(file('filtered.har'),{urlFilter:/\/recORded$/i})
        await page.routeFromHAR(recorded,{update:true,updateContent:'embed',url:'**/route'})
        await context.tracing.group('First navigation')
        await page.goto(base+'/recorded')
        await page.getByRole('button').click()
        await context.tracing.groupEnd()
        await foreign.goto(base+'/recorded')
        await context.tracing.stopHar()
        const log=JSON.parse(await fs.readFile(file('filtered.har'),'utf8')).log
        assert.equal(log.entries.length,1)
        assert.equal(log.entries[0].request.url,base+'/recorded')
        assert.match(log.entries[0].response.content.text,/recorded/)
        await context.tracing.stopChunk({path:file('first.zip')})
        await context.tracing.startChunk({title:'Second'})
        await extra.goto(base+'/route')
        await page.goto(base+'/route')
        await context.tracing.stop({path:file('second.zip')})
        const api=context.request
        await api.tracing.startHar(file('api.har'))
        await api.tracing.start({title:'API',snapshots:true})
        const response=await api.get(base+'/api')
        assert.equal(response.status(),200)
        await api.tracing.stop({path:file('api.zip')})
        await api.tracing.stopHar()
        const apiLog=JSON.parse(await fs.readFile(file('api.har'),'utf8')).log
        assert.equal(apiLog.entries.length,1)
        assert.match(apiLog.entries[0].response.content.text,/api/)
        await context.close()
        const routes=JSON.parse(await fs.readFile(recorded,'utf8')).log.entries
        assert.equal(routes.length,1)
        assert.equal(routes[0].request.url,base+'/route')
        assert.match(routes[0].response.content.text,/route/)
        for(const name of ['first.zip','second.zip','api.zip','channel.har.zip']){
            const bytes=await fs.readFile(file(name))
            assert.equal(bytes.readUInt32LE(),0x04034b50)
            assert(bytes.includes(Buffer.from(name==='channel.har.zip'?'har.har':'trace.trace')))
        }
        server.close()
        server.closeAllConnections()
        const replay=await first.newPage()
        await replay.routeFromHAR(archive)
        await replay.goto(base+'/recorded')
        assert.equal(await replay.title(),'recorded')
        await replay.close()
    }finally{
        await foreign.close()
        if(server.listening)server.close()
        server.closeAllConnections()
    }
}
// Chromium's recorder includes the whole process. Do not publish a
// partial recording when another controller visits during the trace.
async function performanceTrace(browser){
    const page=await browser.newPage()
    try{
        const options={categories:['-*','blink.user_timing']}
        await browser.startTracing(page,options)
        await assert.rejects(browser.startTracing(),/already running/)
        await page.evaluate(()=>performance.mark('only-this-peer'))
        const data=await browser.stopTracing()
        assert(JSON.parse(data.toString()).traceEvents.some(e=>e.name==='only-this-peer'))
        await assert.rejects(browser.stopTracing(),/not running/)
        await browser.startTracing(undefined,options)
        const visitor=await connect()
        try{
            await (await visitor.newPage()).goto('data:text/html,<title>Not shared</title>')
            await assert.rejects(visitor.stopTracing(),/not running/)
            await assert.rejects(browser.stopTracing(),/discarded/)
            await assert.rejects(browser.startTracing(page),/shared|another controller/)
        }finally{await visitor.close()}
        assert.equal(await page.evaluate(()=>6*7),42)
    }finally{await page.close()}
}

// Drive the public client against the Rust peer. Look at the actual
// DOM after every stop so a notification alone cannot pass the test.
async function debugging(first,second){
    const left=await first.newContext(),right=await second.newContext()
    const page=await left.newPage(),other=await right.newPage()
    page.setDefaultTimeout(15000)
    await page.setContent('<button style="position:absolute;left:20px;top:20px">Go</button><input>')
    await page.evaluate(()=>{
        window.log=[]
        document.addEventListener('click',e=>log.push([e.target.textContent,e.isTrusted]))
    })
    const dbg=left.debugger
    const changed=()=>once(dbg,'pausedstatechanged')
    const calls=new Map(),history=new Map()
    dbg.on('apicallsupdated',rows=>{
        for(const row of rows){
            const previous=calls.get(row.id)
            calls.set(row.id,{...row,logs:[...(previous?.logs||[]),...row.newLogEntries]})
            history.set(row.id,[...(history.get(row.id)||[]),row.status])
        }
    })
    const clicks=()=>[...calls.values()].filter(row=>row.title.includes('Click'))
    assert.equal(dbg.pausedDetails(),null)
    await page.pause()
    await assert.rejects(dbg.resume(),/not paused/)
    await dbg.requestPause()
    await page._wrapApiCall(()=>page.click('button'),{internal:true})
    assert.equal(dbg.pausedDetails(),null)
    let stop=changed()
    const pending=page.click('button')
    await stop
    const detail=dbg.pausedDetails()
    assert.match(detail.title,/Click/)
    assert.match(detail.location.file,/browser_server\.cjs/)
    assert(detail.location.line>0 && detail.location.column>0)
    await assert.rejects(dbg.requestPause(),/already paused/)
    await other.setContent('<title>independent</title>')
    assert.equal(await other.title(),'independent')
    assert.deepEqual(await page.evaluate(()=>log),[['Go',true]])
    assert.equal(right.debugger.pausedDetails(),null)
    await dbg._enable()
    assert.equal(clicks().length,1)
    assert.equal(clicks()[0].status,'running')
    assert.deepEqual(clicks()[0].location,detail.location)
    await Promise.all([changed(),dbg.next(),pending])
    assert.equal(dbg.pausedDetails(),null)
    assert.equal(clicks()[0].status,'success')
    stop=changed()
    const pause=page.pause()
    await stop
    assert.match(dbg.pausedDetails().title,/Pause/)
    // Only the click on the chosen source line may consume this stop.
    const line=Number(Error().stack.match(/browser_server\.cjs:(\d+)/)[1])
    await Promise.all([changed(),dbg.runTo({file:'browser_server.cjs',line:line+4}),pause])
    await page.content()
    stop=changed()
    const target=page.click('button')
    await stop
    assert.equal(dbg.pausedDetails().location.line,line+4)
    await Promise.all([changed(),dbg.resume(),target])
    await dbg.requestPause()
    await page._wrapApiCall(()=>page.click('button'),{internal:true})
    assert.equal(clicks().length,2)
    stop=changed()
    const moving=page.click('button')
    await stop
    const paused=clicks().at(-1)
    assert.equal(paused.status,'running')
    assert(paused.actionPoint.x>20 && paused.actionPoint.y>20)
    assert.equal(await page.evaluate(()=>log.length),4)
    await page.evaluate(()=>{
        document.querySelector('button').outerHTML=
            '<div style="position:absolute;left:20px;top:20px;width:100px;height:60px">Wrong</div>'+
            '<button style="position:absolute;left:230px;top:40px">New</button>'
    })
    await Promise.all([changed(),dbg.resume(),moving])
    assert.deepEqual(await page.evaluate(()=>log.at(-1)),['New',true])
    const done=calls.get(paused.id)
    assert(done.actionPoint.x>230 && done.logs.length>=2)
    assert.equal(history.get(paused.id)[0],'running')
    assert.equal(history.get(paused.id).at(-1),'success')
    await dbg.requestPause()
    stop=changed()
    const filling=page.fill('input','value')
    await stop
    assert.equal(await page.locator('input').inputValue(),'')
    await Promise.all([changed(),dbg.resume(),filling])
    assert.equal(await page.locator('input').inputValue(),'value')
    await assert.rejects(page.click('#missing',{timeout:250}),/timed out|Timeout/)
    assert.equal(clicks().at(-1).status,'error')
    assert(clicks().at(-1).error)
    // Releasing a page with a paused gesture must not block the next
    // command or let the gesture continue in a different document.
    await dbg.requestPause()
    stop=changed()
    const rejected=assert.rejects(page.click('button'),/closed|disposed/)
    await stop
    await page.close()
    await rejected
    assert.equal(dbg.pausedDetails(),null)
    await left.close()
    await right.close()
}

// Action updates replace a single logical edit. Signals amend the
// originating page only, even when another page owns the last action.
function captureLog(){
    const actions=[],signals=[]
    return {
        actions,signals,
        actionAdded(page,data,code){actions.push({page,data,code})},
        actionUpdated(page,data,code){
            assert(actions.length)
            assert(actions.at(-1).page===page)
            actions[actions.length-1]={page,data,code}
        },
        signalAdded(page,data,code){signals.push({page,data,code})}
    }
}
async function recordActions(first){
    const context=await first.newContext(),log=captureLog()
    await context._startRecording({},log)
    const p=await context.newPage()
    p.setDefaultTimeout(15000)
    await p.setContent('<button>Submit</button><input><input type=password>')
    await p.locator('button').dblclick()
    await p.locator('input').first().pressSequentially('Hello')
    await p.locator('input').last().fill('private-value')
    await p.evaluate(()=>{
        document.querySelector('button').click()
        document.querySelector('input').dispatchEvent(new Event('input',{bubbles:true}))
    })
    const other=await context.newPage()
    await other.evaluate(()=>alert('unrelated'))
    await context._stopRecording()
    assert.deepEqual(log.actions.map(r=>r.data.name),['click','fill','fill'])
    assert(log.actions.every(r=>r.page===p))
    const [click,fill,secret]=log.actions
    assert.equal(click.data.selector,'internal:role=button[name="Submit"i]')
    assert.equal(click.data.clickCount,2)
    assert.equal(click.data.ref,'e2')
    assert.match(click.data.ariaSnapshot,/- button "Submit".*\[ref=e2\]/)
    assert.equal(click.code,"await page.getByRole('button', { name: 'Submit' }).dblclick();")
    assert.equal(fill.data.selector,'internal:role=textbox')
    assert.equal(fill.data.text,'Hello')
    assert.match(fill.data.ariaSnapshot,/\[active\].*: Hello/)
    assert.equal(fill.code,"await page.getByRole('textbox').fill('Hello');")
    assert(!JSON.stringify([secret.data,secret.code]).includes('private-value'))
    assert.equal(secret.data.sensitive,true)
    assert(log.signals.some(r=>r.page===other && r.data.name==='dialog' && !r.code))
    await p.click('button')
    assert.equal(log.actions.length,3)
    const next=captureLog()
    await context._startRecording({language:'python'},next)
    await p.click('button',{button:'right'})
    await context._stopRecording()
    assert.equal(next.actions.length,1)
    assert.equal(next.actions[0].data.button,'right')
    assert.equal(next.actions[0].code,'page.get_by_role("button", name="Submit").click(button="right")')
    const last=captureLog()
    await context._startRecording({},last)
    await p.goto('data:text/html,<a href="about:blank" target="_blank">Open</a>')
    const popup=p.waitForEvent('popup')
    await p.click('a')
    await (await popup).close()
    await context._stopRecording()
    const signal=last.signals.find(s=>s.data.name==='popup')
    assert(signal && signal.page===p)
    assert.match(signal.code,/const page1Promise = page.waitForEvent\('popup'\);/)
    assert.match(signal.code,/await page.getByRole\('link', \{ name: 'Open' \}\).click\(\);/)
    assert.match(signal.code,/const page1 = await page1Promise;/)
    await context._startRecording({},captureLog())
    await assert.rejects(context._startRecording({},captureLog()),/already in progress/)
    await assert.rejects(context._showRecorder({mode:'recording'}),/stop it before showing the recorder/)
    await context._stopRecording()
    const pages=context.pages()
    await context._showRecorder({mode:'recording'})
    assert.deepEqual(context.pages(),pages)
    await assert.rejects(context._startRecording({},captureLog()),/close it before starting a recording/)
    await context.close()
}

async function sharedRecording(first){
    const next=await connect()
    const [left]=first.contexts(),[right]=next.contexts()
    const [a]=left.pages(),[b]=right.pages()
    await a.evaluate(()=>document.body.innerHTML='<button>Before</button><button>After</button>')
    const one=captureLog(),two=captureLog()
    await left._startRecording({},one)
    await a.click('button >> nth=0')
    await right._startRecording({},two)
    await left._stopRecording()
    await b.click('button >> nth=1')
    await right._stopRecording()
    assert.deepEqual(one.actions.map(r=>r.data.selector),['internal:role=button[name="Before"i]'])
    assert.deepEqual(two.actions.map(r=>r.data.selector),['internal:role=button[name="After"i]'])
    assert(one.actions[0].page===a && two.actions[0].page===b)
    await right._startRecording({},two)
    await left._startRecording({},one)
    await next.close()
    await a.click('button >> nth=1')
    await left._stopRecording()
    assert.equal(one.actions.length,2)
}

// Installing on a live page must also cover later frames, without
// overwriting another context's globals or granting a host callback.
async function consoleHelpers(browser){
    const ctx=await browser.newContext(), outside=await browser.newContext()
    try {
        const p=await ctx.newPage(), other=await outside.newPage()
        await p.setContent('<div>Alpha</div><div><button data-testid="b">Update</button></div><div hidden>Beta</div>')
        await ctx._exposeConsoleApi()
        await ctx._exposeConsoleApi()
        const values=await p.evaluate(()=>{
            const pw=window.playwright, submit=pw.getByRole('button',{name:/update/i})
            const el=submit.element
            return [pw.$$('div').length,pw.locator('div',{has:submit}).element.textContent,
                pw.locator('div',{hasNotText:/beta/i}).visible().elements.length,
                pw.locator('div').last().element.hidden,pw.$(pw.selector(el))===el,
                submit.and(pw.getByTestId('b')).element===el,pw.generateLocator(el),
                pw.ariaSnapshot().includes('button "Update"'),pw.resume()]
        })
        assert.deepEqual(values,[3,'Update',2,true,true,true,"getByTestId('b')",true,false])
        assert.equal(await other.evaluate(()=>typeof window.playwright),'undefined')
        await p.goto('data:text/html,<iframe srcdoc="<button>More</button>"></iframe>')
        assert.equal(await p.frames()[1].evaluate(()=>playwright.getByText('more').element.localName),'button')
    } finally {
        await ctx.close()
        await outside.close()
    }
}

// A context worker has no parent frame. Route and console identities
// must stay valid after the registering page has gone away.
async function serviceWorkers(browser){
    const server=http.createServer((req,res)=>{
        if(req.url==='/scope.js'){
            res.writeHead(200,{'Content-Type':'application/javascript'})
            return res.end("self.value=42;self.addEventListener('activate',e=>e.waitUntil(self.clients.claim()))")
        }
        res.writeHead(200,{'Content-Type':'text/html'})
        res.end('<title>Worker</title>')
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    const context=await browser.newContext()
    context.setDefaultTimeout(4000)
    try{
        const page=await context.newPage()
        await page.goto('http://127.0.0.1:'+server.address().port+'/page')
        const opened=context.waitForEvent('serviceworker',w=>w.url().endsWith('/scope.js'))
        await page.evaluate(async()=>{
            await navigator.serviceWorker.register('/scope.js')
            await navigator.serviceWorker.ready
        })
        const worker=await opened
        assert(context.serviceWorkers().includes(worker))
        const logged=page.waitForEvent('console',m=>m.text()==='hello-sw')
        await worker.evaluate(()=>console.log('hello-sw'))
        const message=await logged
        assert(message.worker()===worker && message.page()===null)
        const object=await worker.evaluateHandle(()=>({n:self.value}))
        await page.close()
        assert.equal(await object.evaluate(o=>o.n),42)
        await object.dispose()
        let source
        await context.route('**/worker-fetch',route=>{
            source=route.request().serviceWorker()
            return route.fulfill({body:'intercepted'})
        })
        const received=context.waitForEvent('response',r=>r.url().endsWith('/worker-fetch'))
        assert.equal(await worker.evaluate(async()=>await (await fetch('/worker-fetch')).text()),'intercepted')
        const response=await received
        assert(source===worker && response.request().serviceWorker()===worker)
        assert.throws(()=>response.frame(),/Service Worker/i)
        assert.equal(await response.text(),'intercepted')
        assert.equal(context.pages().length,0)
        const closed=worker.waitForEvent('close')
        await context.close()
        assert(await closed===worker)
        assert.equal(context.serviceWorkers().length,0)
    }finally{
        await context.close()
        server.close()
    }
}

async function test(){
    const first = await connect()
    if(mode==='shared'){
        assert.equal(first.contexts().length,1)
        const [page] = first.contexts()[0].pages()
        assert.equal(await page.title(),'Shared')
        assert.equal(await page.evaluate(()=>document.title),'Shared')
        if(engine==='chromium')await assert.rejects(first.startTracing(page),/dedicated temporary browser/)
        await sharedRecording(first)
        await sharedRoutes(first)
        return
    }
    if(mode==='console'||mode==='recorder'){
        await consoleHelpers(first)
        if(mode==='recorder')await recordActions(first)
        await first.close()
        return
    }
    if(mode==='isolated' && engine==='chromium'){
        await performanceTrace(first)
        await serviceWorkers(first)
    }
    const second = await connect()
    if(mode==='reuse'||mode==='recordings'||mode==='debug'){
        if(mode==='debug')await debugging(first,second)
        else if(mode==='reuse')await reuse(first,second)
        else {
            await recordings(first,second)
            await videos(first,second)
            await screencasts(first)
            await screenshotAssertions(first)
        }
        await first.close()
        await second.close()
        return
    }
    const {selectors}=require(process.env.CH_TEST_PLAYWRIGHT_CORE)
    await selectors.register('by-key',()=>({
        queryAll(root,key){return Array.from(root.querySelectorAll('[data-key]')).filter(e=>e.dataset.key===key)}
    }))
    assert.equal(first.contexts().length,0)
    assert.equal(second.contexts().length,0)
    const left = await first.newContext({viewport:{width:620,height:420},locale:'en-US'})
    const right = await second.newContext()
    await api(left,right)
    await locatorHandlers(left)
    await cdpSessions(first,second,left,right)
    await coverage(left)
    await unload(left)
    await webmcp(left)
    await downloads(left)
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
    await network(a,b)
    await bindings(a,b)
    await uploads(a)
    await a.setContent('<main><button data-key="a" data-qa="save">Apply</button></main>')
    await a.evaluate(()=>window.selectorMarker='main')
    await selectors.register('isolated',()=>({
        queryAll(root,s){return window.selectorMarker===undefined?root.querySelectorAll(s):[]}
    }),{contentScript:true})
    assert.equal(await a.locator('by-key=a').textContent(),'Apply')
    assert.equal(await a.locator('isolated=button').textContent(),'Apply')
    assert.equal(await a.locator('main').filter({has:a.locator('by-key=a')}).count(),1)
    selectors.setTestIdAttribute('data-qa')
    assert.equal(await a.getByTestId('save').textContent(),'Apply')
    // Verify a generated selector can resolve a replacement node. The
    // picker consumes its trusted click and releases the next one.
    const normalized=await a.locator('button').normalize()
    await a.evaluate(()=>{
        window.taps=0
        const replacement=document.createElement('button')
        replacement.dataset.qa='save'
        replacement.textContent='Confirm'
        replacement.onclick=()=>++window.taps
        document.querySelector('button').replaceWith(replacement)
    })
    assert.equal(await normalized.textContent(),'Confirm')
    await assert.rejects(a.locator('.missing').normalize(),/No element matching/)
    const pick=a.pickLocator()
    await a.locator('[data-cyberhand-picker]').waitFor({state:'attached'})
    const button=await normalized.boundingBox()
    await a.mouse.click(button.x+5,button.y+5)
    const selected=await pick
    assert.equal(await a.evaluate(()=>window.taps),0)
    await selected.click()
    assert.equal(await a.evaluate(()=>window.taps),1)
    const cancelled=assert.rejects(a.pickLocator(),/cancelled/)
    await a.locator('[data-cyberhand-picker]').waitFor({state:'attached'})
    await a.cancelPickLocator()
    await cancelled
    await assert.rejects(selectors.register('by-key',()=>({})),/already registered/)
    await assertions(a)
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
