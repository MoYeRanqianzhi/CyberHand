// The official server is a test-only peer. Its endpoint goes to the
// parent over a private pipe and its lifetime ends with the input stream.
const core=require(process.env.CH_TEST_PLAYWRIGHT_CORE)
async function fixture(){
    const engine=process.argv[2]
    const features=engine==="chromium"?{args:["--enable-features=WebMCP"]}:
        engine==="firefox"?{firefoxUserPrefs:{"dom.modelcontext.enabled":true,"dom.modelcontext.testing.enabled":true}}:{}
    const server=await core[engine].launchServer({
        ...features,
        headless:true,executablePath:process.env.CH_BROWSER_EXECUTABLE,host:'127.0.0.1',port:0
    })
    try{
        process.stdout.write(server.wsEndpoint()+'\n')
        for await(const _ of process.stdin)break
    }finally{
        await server.close()
    }
}
fixture().catch(error=>{console.error(error);process.exitCode=1})
