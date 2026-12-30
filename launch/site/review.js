// A staged Harness run example. Only the interactive main agent has a
// workflow handle. args.issues is the parsed result.issues of run.json.
// The two roles inspect the reported exception and compare it to the
// attached project, never execute shell commands in the script.
const review = workflow(async w => {
    return await w.pipeline(args.issues,
        item => w.agent({task: args.check + JSON.stringify(item)}),
        async first => {
            if (first.status !== "done") return first
            return await w.agent({task: args.verify + first.message})
        })
})
return await review.wait()
