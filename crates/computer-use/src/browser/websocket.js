// The browser owns the network connection, including cookies, proxy,
// Origin, TLS and CSP checks. A mock stays entirely in this document.
// Each installed route disappears with the binding that created it.
(call,wide,owner)=>{
    const key=Symbol.for("CyberHand.WebSocket")
    function create(){
        const Native=globalThis.WebSocket
        const rules=[],sockets=new Map()
        const bytes=value=>new Uint8Array(ArrayBuffer.isView(value)
            ?new Uint8Array(value.buffer,value.byteOffset,value.byteLength):value)
        const toWire=async data=>{
            if(typeof data==="string")return data
            const view=bytes(data instanceof Blob?await data.arrayBuffer():data)
            let binary=""
            for(let i=0;i<view.length;i+=8192)binary+=String.fromCharCode(...view.subarray(i,i+8192))
            return {base64:btoa(binary)}
        }
        const fromWire=data=>typeof data==="string"?data:Uint8Array.from(atob(data.base64),c=>c.charCodeAt(0))
        class Routed extends EventTarget{
            #id=Array.from(crypto.getRandomValues(new Uint32Array(4))).join("-")
            #url
            #protocols
            #rule
            #server
            #state=0
            #chain=Promise.resolve()
            #binary="blob"
            #buffered=0
            #handlers={}
            #before=[]
            #events=new Map()
            constructor(url,protocols=[]){
                super()
                const address=new URL(url,document.baseURI)
                if(address.protocol==="http:")address.protocol="ws:"
                if(address.protocol==="https:")address.protocol="wss:"
                if(!["ws:","wss:"].includes(address.protocol)||address.href.includes("#"))
                    throw new DOMException("Invalid WebSocket URL","SyntaxError")
                this.#url=address.href
                this.#protocols=typeof protocols==="string"?[protocols]:Array.from(protocols,String)
                if(new Set(this.#protocols).size!==this.#protocols.length ||
                    this.#protocols.some(p=>!/^[-!#$%&'*+.^_\x60|~0-9A-Za-z]+$/.test(p)))
                    throw new DOMException("Invalid WebSocket subprotocol","SyntaxError")
                if(sockets.size>=512)throw new DOMException("Too many routed sockets","QuotaExceededError")
                if(sockets.has(this.#id))throw new DOMException("Duplicate socket id","InvalidStateError")
                sockets.set(this.#id,this)
                this.#enqueue(()=>this.#start())
            }
            get url(){return this.#url}
            get protocol(){return this.#server?.protocol??(this.#state===1?this.#protocols[0]??"":"")}
            get extensions(){return this.#server?.extensions??""}
            get readyState(){return this.#state}
            get binaryType(){return this.#binary}
            set binaryType(type){if(type==="arraybuffer"||type==="blob")this.#binary=type}
            get bufferedAmount(){return this.#buffered+(this.#server?.bufferedAmount??0)}
            get [Symbol.toStringTag](){return "WebSocket"}
            static [Symbol.hasInstance](value){return value instanceof Native || super[Symbol.hasInstance](value)}
            static {
                for(const name of ["OPEN","CONNECTING","CLOSING","CLOSED"]){
                    Object.defineProperty(this,name,{value:Native[name],enumerable:true})
                    Object.defineProperty(this.prototype,name,{value:Native[name],enumerable:true})
                }
                for(const name of ["open","message","error","close"]){
                    Object.defineProperty(this.prototype,"on"+name,{
                        enumerable:true,configurable:true,
                        get(){return this.#events.get(name)??null},
                        set(fn){
                            if(this.#events.has(name))this.removeEventListener(name,this.#events.get(name))
                            this.#events.delete(name)
                            if(typeof fn==="function"){this.#events.set(name,fn);this.addEventListener(name,fn)}
                        }
                    })
                }
            }
            #enqueue(fn){
                this.#chain=this.#chain.then(fn).catch(()=>{
                    this.dispatchEvent(new Event("error"))
                    this.#closeServer()
                    this.#finish(1006,"",false)
                })
            }
            async #start(){
                for(const candidate of rules.slice()){
                    if(this.#state!==0)return
                    const decision=await candidate.call({kind:"open",id:this.#id,url:this.#url,protocols:this.#protocols})
                    if(!decision)continue
                    this.#rule=candidate
                    this.#handlers=decision.handlers
                    this.#before.push(...decision.actions)
                    if(!decision.connect){this.#open();return}
                    break
                }
                if(this.#state!==0)return
                const server=this.#server=new Native(this.#url,this.#protocols)
                server.binaryType="arraybuffer"
                server.onopen=()=>this.#open()
                server.onerror=()=>this.dispatchEvent(new Event("error"))
                server.onmessage=e=>this.#enqueue(()=>this.#message("server",e.data))
                server.onclose=e=>this.#enqueue(()=>this.#end("server",e.code,e.reason,e.wasClean))
            }
            #open(){
                if(this.#state!==0)return
                this.#state=1
                this.dispatchEvent(new Event("open"))
                for(const action of this.#before)this.#apply(action)
                this.#before=[]
            }
            #deliver(data){
                if(this.#state!==1)return
                if(typeof data!=="string")data=this.#binary==="blob"?new Blob([data]):bytes(data).buffer
                this.dispatchEvent(new MessageEvent("message",{data,origin:new URL(this.url).origin}))
            }
            // Page and upstream are independent. In particular, the
            // client may still forward a close code after the page has
            // seen its own close event. Retain that upstream until the
            // client closes it, the server exits, or the rule retires.
            #cleanup(){
                if(this.#state!==3 || this.#server?.readyState<3 || !sockets.delete(this.#id))return
                this.#rule?.call({id:this.#id,kind:"ended"}).catch(()=>{})
            }
            #closeServer(code,reason){
                if(!this.#server || this.#server.readyState>=2)return
                // Reserved receive-only codes (e.g. abnormal closure)
                // cannot be passed back into WebSocket.close().
                if(code===1000 || (code>=3000 && code<=4999))this.#server.close(code,reason)
                else this.#server.close()
            }
            #finish(code=1000,reason="",wasClean=true){
                if(this.#state===3)return
                this.#state=3
                this.dispatchEvent(new CloseEvent("close",{code,reason,wasClean}))
                this.#cleanup()
            }
            async #request(kind,side,params){
                const result=await this.#rule.call({kind,id:this.#id,side,...params})
                this.#handlers=result.handlers
                for(const action of result.actions)this.#apply(action)
            }
            async #message(side,data){
                if(this.#handlers[side])return this.#request("message",side,{message:await toWire(data)})
                if(side==="server")this.#deliver(data)
                else if(this.#server?.readyState===1)this.#server.send(data)
            }
            async #end(side,code,reason,clean){
                if(this.#state===3 && side==="page")return
                if(this.#handlers[side+"Close"]){
                    await this.#request("close",side,{code,reason,wasClean:clean})
                    if(side==="page")this.#finish(code,reason,clean)
                }else{
                    if(side==="page")this.#closeServer(code,reason)
                    this.#finish(code,reason,clean)
                }
                this.#cleanup()
            }
            send(data){
                if(this.#state===0)throw new DOMException("Socket is connecting","InvalidStateError")
                if(this.#state!==1)return
                if(ArrayBuffer.isView(data)||data instanceof ArrayBuffer)data=bytes(data).slice()
                else if(!(data instanceof Blob))data=String(data)
                const n=typeof data==="string"?new TextEncoder().encode(data).length:data.byteLength??data.size
                this.#buffered+=n
                this.#enqueue(async()=>{
                    try{await this.#message("page",data)}
                    finally{this.#buffered-=n}
                })
            }
            close(code,reason=""){
                if(code!==undefined && code!==1000 && !(code>=3000&&code<=4999))
                    throw new DOMException("Invalid close code","InvalidAccessError")
                if(new TextEncoder().encode(reason).length>123)
                    throw new DOMException("Close reason is too long","SyntaxError")
                if(this.#state>=2)return
                this.#state=2
                this.#enqueue(()=>this.#end("page",code,reason,true))
            }
            #apply(action){
                if(action.listen){this.#handlers[action.listen]=true;return}
                if(this.#state===0){this.#before.push(action);return}
                if(action.side==="server"){
                    if(action.close)this.#closeServer(action.code,action.reason)
                    else if(this.#server?.readyState===1)this.#server.send(fromWire(action.message))
                }else if(action.close){
                    if(this.#state!==3)this.#enqueue(()=>this.#end("page",action.code,action.reason,action.wasClean))
                }else this.#deliver(fromWire(action.message))
            }
            static dispatchAction(owner,id,action){
                const socket=sockets.get(id)
                if(socket && socket.#rule?.owner===owner)socket.#apply(action)
            }
            static retire(rule){
                for(const socket of sockets.values()){
                    if(socket.#rule!==rule)continue
                    socket.#closeServer()
                    socket.#finish(1001,"Route disposed")
                    sockets.delete(socket.#id)
                }
            }
        }
        const registry=Object.freeze({apply:Routed.dispatchAction,register(rule){
            rules.unshift(rule)
            rules.sort((a,b)=>Number(a.wide)-Number(b.wide))
            return ()=>{
                const index=rules.indexOf(rule)
                if(index>=0)rules.splice(index,1)
                Routed.retire(rule)
                if(!rules.length){
                    if(globalThis.WebSocket===Routed)globalThis.WebSocket=Native
                    if(globalThis[key]===registry)delete globalThis[key]
                }
            }
        }})
        globalThis[key]=registry
        globalThis.WebSocket=Routed
        return registry
    }
    const state=globalThis[key]??create()
    return state.register({call,wide,owner})
}
