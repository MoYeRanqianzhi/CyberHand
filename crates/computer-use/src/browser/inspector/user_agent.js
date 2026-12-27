// Replace only our own previous getter or the browser's cached result.
// A site may have defined its own value and retains control over it.
value => {
    const nav = window.navigator
    const own = Object.getOwnPropertyDescriptor(nav, "userAgent")
    const key = Symbol.for("CyberHand.userAgent")
    if (own) {
        if (!own.configurable || !own.get?.[key]) return
    } else {
        const getter = Object.getOwnPropertyDescriptor(Navigator.prototype, "userAgent")?.get
        if (!getter || !Function.prototype.toString.call(getter).includes("[native code]")) return
        if (getter.call(nav) === value) return
    }
    const get = () => value
    Object.defineProperty(get, key, {value:true})
    Object.defineProperty(nav, "userAgent", {get, configurable:true, enumerable:true})
}
