// npm generates Windows command shims from the bin paths in package.json.
// Use explicit .exe targets so PowerShell, cmd and Git Bash agree. On Linux
// the same paths sit behind extensionless symlinks. Select the bundled ELF
// files once at install time so no interpreter or download is needed at run time.
const fs = require('node:fs')
const path = require('node:path')

if (process.platform === 'linux' && !process.report.getReport().header.glibcVersionRuntime) {
  throw new Error('The CyberHand Linux binaries require glibc')
}

for (const program of ['cyberhand', 'cyberhand-harness']) {
  const linux = path.join(__dirname, 'bin', program)
  // Keep exactly one executable per program. npm rebuild may run this
  // hook again after the other platform's files have already gone.
  if (process.platform === 'win32') {
    fs.rmSync(linux, { force: true })
  } else if (fs.existsSync(linux)) {
    fs.chmodSync(linux, 0o755)
    fs.renameSync(linux, linux + '.exe')
  }
}
