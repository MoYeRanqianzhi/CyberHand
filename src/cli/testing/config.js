// Configuration crosses the Rust boundary as JSON. Restore regex
// filters only at their declared positions and share project objects
// between projects, filteredProjects, testInfo and reporter suites.
function __chFullConfig(config){
    const selected=new Set(config.filteredProjects)
    config.filteredProjects=config.projects.filter(p=>selected.has(p.name))
    function pattern(value){
        if(Array.isArray(value))return value.map(pattern)
        if(typeof value?.$regex==="string")return new RegExp(value.$regex,value.flags??"")
        return value
    }
    for(const c of [config,...config.projects]){
        c.grep=pattern(c.grep??/.*/)
        c.grepInvert=pattern(c.grepInvert??null)
    }
    for(const p of config.projects){
        p.testMatch=pattern(p.testMatch??/\.(test|spec)\.(?:[cm]?[jt]s|[jt]sx)$/i)
        p.testIgnore=pattern(p.testIgnore??[])
    }
    return config
}
