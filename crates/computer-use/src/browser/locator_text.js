// Format script source as text. User-facing names and selector strings
// are quoted data, including line breaks and single quotes.
function __chLocatorText(frames,steps) {
    const quote=value=>"'"+JSON.stringify(value).slice(1,-1).replace(/\\"/g,'"').replace(/'/g,"\\'").replace(/\u2028/g,"\\u2028").replace(/\u2029/g,"\\u2029")+"'"
    function print(value){
        if(typeof value==="string")return quote(value)
        if(value?.regex!==undefined)return "new RegExp("+quote(value.regex)+", "+quote(value.flags||"")+")"
        return JSON.stringify(value)
    }
    function render({by,value,options={},engine,display}){
        // A raw role operator can have no getByRole equivalent. Keep
        // the original selector as a quoted string for display only.
        if(by==="role" && options.match && display)return "locator("+quote(display)+")"
        if(by==="css")return "locator("+quote(options.light?"css:light="+value:value)+")"
        if(by==="ariaTemplate")return "locator("+quote("aria-template="+JSON.stringify(value))+")"
        if(by==="xpath")return "locator("+quote("xpath="+value)+")"
        if(by==="nth")return value===0?"first()":value===-1?"last()":"nth("+value+")"
        if(by==="custom")return "locator("+quote(engine+"="+value)+")"
        if(by==="text" && (options.immediate || options.light)){
            const body=value?.regex!==undefined?"/"+value.regex+"/"+(value.flags||""):
                options.immediate?'"'+value.replace(/["\\]/g,"\\$&")+'"':value
            return "locator("+quote((options.light?"text:light=":"text=")+body)+")"
        }
        if(by==="testId" && options.light)return "locator("+quote(options.attribute+":light="+value)+")"
        if(["role","text","testId","placeholder","label","title","altText","ref"].includes(by)){
            // In the channel grammar every string carries a matching
            // mode. Omit implicit defaults when rendering script syntax.
            const keys=Object.keys(options).filter(k=>k!=="attribute" && k!=="light" && /^[A-Za-z]+$/.test(k) && options[k]!==undefined &&
                (k!=="exact" || (by!=="testId" && options.exact===true)))
            const args=keys.map(k=>k+": "+print(options[k]))
            return "getBy"+by[0].toUpperCase()+by.slice(1)+"("+print(value)+(args.length?", { "+args.join(", ")+" }":"")+")"
        }
        // Nested locators remain expressions, not JSON arrays containing
        // private step fields. A within step already follows its parent.
        const inner=target=>"page."+target.map(render).join(".")
        if(by==="and" || by==="or" || by==="within")return (by==="within"?"locator":by)+"("+inner(value)+")"
        if(by==="filter"){
            const keys=["has","hasNot","hasText","hasNotText","visible"].filter(k=>value[k]!==undefined)
            const fields=keys.map(k=>k+": "+(k==="has"||k==="hasNot"?inner(value[k]):print(value[k])))
            return "filter({ "+fields.join(", ")+" })"
        }
        return "locator("+print([{by,value}])+")"
    }
    return [...frames.map(path=>path.map(render).join(".")+".contentFrame()"),...steps.map(render)].join(".")
}
