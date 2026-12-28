// The official server is a test-only peer. Its endpoint goes to the
// parent over a private pipe and its lifetime ends with the input stream.
const core=require(process.env.CH_TEST_PLAYWRIGHT_CORE)
async function fixture(){
    const server=await core[process.argv[2]].launchServer({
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
