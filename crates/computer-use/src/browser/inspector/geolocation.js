// WebKit reports a one-time failure when the override is cleared, then
// supplies its previous position to each new request. Keep permission
// checks, timeouts and watch IDs native. While unavailable, convert that
// stale success to the same error a new position request should receive.
(() => {
    const key=Symbol.for("CyberHand.positionUnavailable")
    if(globalThis[key] || !globalThis.Geolocation)return
    const proto=Geolocation.prototype
    const originals=[]
    for(const name of ["getCurrentPosition","watchPosition"]){
        const original=Object.getOwnPropertyDescriptor(proto,name)
        const wrapper=function(success,failure,options){
            if(typeof success!=="function")return Reflect.apply(original.value,this,arguments)
            return original.value.call(this,position=>{
                if(!globalThis[key])return success(position)
                if(!failure)return
                const error=Object.create(GeolocationPositionError.prototype,{
                    code:{value:2},message:{value:"Position unavailable"}
                })
                failure(error)
            },failure,options)
        }
        originals.push([name,original,wrapper])
        Object.defineProperty(proto,name,{...original,value:wrapper})
    }
    Object.defineProperty(globalThis,key,{configurable:true,value:()=>{
        for(const [name,original,wrapper] of originals){
            if(proto[name]===wrapper)Object.defineProperty(proto,name,original)
        }
        delete globalThis[key]
    }})
})();
