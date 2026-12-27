// WebKit can cache both a successful permission decision and the last
// position in a document. Keep permission checks and request scheduling
// native. Reject a cached success after revocation or while the emulated
// location is unavailable. Never turn a native failure into a success.
(grants, unavailable) => {
    if(!globalThis.Geolocation)return
    const key=Symbol.for("CyberHand.geolocation")
    const allowed=grants[globalThis.origin]??grants["*"]??false
    if(globalThis[key]){
        globalThis[key](allowed,unavailable)
        return
    }
    if(!allowed&&!unavailable)return
    const proto=Geolocation.prototype
    const clear=proto.clearWatch
    const watches=new Map()
    let granted=allowed,revoked=false,epoch=0
    function deny(callback,code){
        if(typeof callback!=="function")return
        const error=Object.create(GeolocationPositionError.prototype,{
            code:{value:code},message:{value:code===1?"Permission denied":"Position unavailable"}
        })
        callback(error)
    }
    // Suppress only a stale positive result. Native prompt/denied
    // decisions and permissions for other capabilities stay intact.
    if(globalThis.PermissionStatus){
        const proto=PermissionStatus.prototype
        const state=Object.getOwnPropertyDescriptor(proto,"state")
        if(state?.configurable&&state.get)Object.defineProperty(proto,"state",{...state,get(){
            const value=state.get.call(this)
            return revoked&&value==="granted"&&this.name==="geolocation"?"prompt":value
        }})
    }
    const wrap=(name,fn)=>{
        const descriptor=Object.getOwnPropertyDescriptor(proto,name)
        Object.defineProperty(proto,name,{...descriptor,value:fn(descriptor.value)})
    }
    wrap("clearWatch",original=>function(id){
        const result=Reflect.apply(original,this,arguments)
        watches.delete(Number(id))
        return result
    })
    for(const name of ["getCurrentPosition","watchPosition"]){
        const watch=name==="watchPosition"
        wrap(name,original=>function(success,failure,options){
            if(typeof success!=="function"||(failure!=null&&typeof failure!=="function"))
                return Reflect.apply(original,this,arguments)
            const generation=epoch
            const id=original.call(this,position=>{
                if(watch&&!watches.has(id))return
                if(revoked||generation!==epoch)return deny(failure,1)
                if(unavailable)return deny(failure,2)
                success(position)
            },error=>{
                if(watch&&!watches.has(id))return
                if(error.code===1&&watch)watches.delete(id)
                if(failure)failure(error)
            },options)
            if(watch&&id){
                if(revoked){
                    clear.call(this,id)
                    queueMicrotask(()=>deny(failure,1))
                }else watches.set(id,{geo:this,failure})
            }
            return id
        })
    }
    Object.defineProperty(globalThis,key,{value:(next,missing)=>{
        unavailable=missing
        if(granted&&!next){
            revoked=true
            epoch++
            for(const [id,{geo,failure}] of watches){
                clear.call(geo,id)
                queueMicrotask(()=>deny(failure,1))
            }
            watches.clear()
        }
        if(next)revoked=false
        granted=next
    }})
}
