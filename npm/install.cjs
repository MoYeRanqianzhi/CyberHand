// npm generates Windows command shims or extensionless Linux links to the
// same bin paths. Put the native ELF at that target on Linux, so neither
// an interpreter nor a download is needed when starting the program.
const fs = require('node:fs')
const path = require('node:path')

if (process.platform === 'linux' && !process.report.getReport().header.glibcVersionRuntime) {
  throw new Error('The CyberHand Linux binaries require glibc')
}

const { name, bin } = require('./package.json')
const program = name === 'cyberhand-cli' ? 'cyberhand' : 'cyberhand-harness'
const binary = path.join(__dirname, 'bin', program)
const linux = binary + '.linux'
// Keep exactly one executable per package. npm rebuild may run this
// hook again after the other platform's files have already gone.
if (process.platform === 'win32') {
  fs.rmSync(linux, { force: true })
} else if (fs.existsSync(linux)) {
  fs.chmodSync(linux, 0o755)
  fs.renameSync(linux, path.join(__dirname, bin[program]))
  if (program === 'cyberhand-harness') fs.rmSync(binary + '.exe')
}
