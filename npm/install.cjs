// npm filters optional dependencies by platform, not by instruction set.
// Probe once during preinstall, before npm creates its shims. The installed
// commands never load Node.js, inspect the registry or run the detector.
const { execFileSync } = require('node:child_process')
const { createHash } = require('node:crypto')
const fs = require('node:fs')
const path = require('node:path')
const { version, bin, optionalDependencies, cyberhandSha256 } = require('./package.json')

const linux = process.platform === 'linux'
const windows = process.platform === 'win32'
const mac = process.platform === 'darwin'
if (linux && !process.report.getReport().header.glibcVersionRuntime) {
  throw new Error('The CyberHand Linux binaries require glibc')
}
const target = process.platform + '-' + process.arch + (linux ? '-gnu' : '')
// The Windows detector and CLI use the MSVC package suffix. Harness
// packages use the original platform name on both systems.
const cliTarget = windows ? target + '-msvc' : target

// npm entries are immutable before either Mac is built. Bind each Mac
// download to the checksum published independently on the same GitHub
// tag, never to a digest supplied by the native npm package itself.
function macChecksums() {
  const arch = process.arch
  if (arch !== 'arm64' && arch !== 'x64') throw new Error('Unsupported CyberHand target: ' + target)
  const asset = 'SHA256SUMS-macos-' + arch
  const url = `https://github.com/MoYeRanqianzhi/CyberHand/releases/download/v${version}/${asset}`
  // Keep the verified manifest next to the installed programs. A rebuild
  // without network access must still check the actual files on disk.
  const cache = path.join(__dirname, `.${asset}-${version}`)
  let manifest
  if (fs.lstatSync(cache, { throwIfNoEntry: false })?.isFile()) {
    manifest = fs.readFileSync(cache, 'utf8')
  } else {
    try {
      // The system curl is needed only while installing on macOS. Ignore
      // user curl settings and refuse redirects to non-HTTPS protocols.
      manifest = execFileSync('curl', ['-q', '--proto', '=https', '--proto-redir', '=https',
        '-fsSL', '--retry', '2', '--max-time', '30', url], { encoding: 'utf8', maxBuffer: 4096 })
    } catch (cause) {
      throw new Error(`Cannot get ${asset} for v${version}. Check the Mac download on GitHub or pin an earlier release.`, { cause })
    }
  }
  const hashes = {}
  for (const line of manifest.trimEnd().split('\n')) {
    const match = /^([a-f0-9]{64})  (cyberhand(?:-harness)?)-macos-(arm64|x64)$/.exec(line)
    if (!match || match[3] !== arch) throw new Error('Invalid ' + asset)
    const pkg = (match[2] === 'cyberhand' ? 'cyberhand-cli' : match[2]) + '-' + target
    if (Object.hasOwn(hashes, pkg)) throw new Error('Duplicate entry in ' + asset)
    hashes[pkg] = match[1]
  }
  if (Object.keys(hashes).length !== 2) throw new Error('Incomplete ' + asset)
  if (!fs.existsSync(cache)) fs.writeFileSync(cache, manifest, { flag: 'wx' })
  return hashes
}

const checksums = mac ? macChecksums() : cyberhandSha256

function matches(file, pkg) {
  // Pin bytes independently of registry metadata, including when a project
  // has hoisted a detector that would otherwise resolve to another version.
  if (!fs.lstatSync(file, { throwIfNoEntry: false })?.isFile()) return false
  // npm can install both components concurrently. Hash fixed-size blocks
  // instead of allocating another copy of each executable in memory.
  const hash = createHash('sha256')
  const buffer = Buffer.allocUnsafe(128 * 1024)
  const fd = fs.openSync(file, 'r')
  try {
    for (;;) {
      const size = fs.readSync(fd, buffer)
      if (size === 0) return hash.digest('hex') === checksums[pkg]
      hash.update(buffer.subarray(0, size))
    }
  } finally {
    fs.closeSync(fd)
  }
}

// macOS uses one native build per architecture. Keep the Intel detector
// local to platforms that actually publish multiple instruction levels.
function detectTier() {
  const probe = 'cyberhand-cpu-' + cliTarget
  if (optionalDependencies[probe] !== version) throw new Error('Unsupported CyberHand target: ' + target)
  let manifest
  try {
    manifest = require.resolve(probe + '/package.json')
  } catch (cause) {
    throw new Error(`Missing ${probe}@${version}. Reinstall with --include=optional.`, { cause })
  }
  const dependency = JSON.parse(fs.readFileSync(manifest, 'utf8'))
  const detector = path.join(path.dirname(manifest), 'bin', linux ? 'cyberhand-cpu' : 'cyberhand-cpu.exe')
  if (dependency.name !== probe || dependency.version !== version || !matches(detector, probe)) {
    throw new Error(`Expected the verified ${probe}@${version} CPU detector`)
  }
  // A nested global dependency can exceed Windows MAX_PATH even when
  // the install prefix and public command paths fit. Node can read the
  // file in that case but CreateProcess needs the extended-length path.
  const tier = execFileSync(path.toNamespacedPath(detector), { encoding: 'utf8' }).trim()
  if (!/^v[1-4]$/.test(tier)) throw new Error('Invalid CyberHand CPU level')
  return tier
}

const tier = mac ? 'v1' : detectTier()
// Each entry declares its own public commands. Select by the long names so
// the two aliases never cause a second download or a second executable.
const pending = []
for (const program of ['cyberhand', 'cyberhand-harness']) {
  if (!bin[program]) continue
  const base = program === 'cyberhand' ? 'cyberhand-cli-' + cliTarget : program + '-' + target
  const native = base + (tier === 'v1' ? '' : '-' + tier)
  if (!Object.hasOwn(checksums, native)) throw new Error('Unsupported CyberHand target: ' + target)
  const file = program + (windows ? '.exe' : '')
  const installed = path.join(__dirname, windows ? 'bin/' + file : bin[program])
  if (!matches(installed, native)) pending.push({ native, file, installed })
}

// Rebuilds can reuse the selected binary offline. For a new install, let
// npm handle its registry settings, cache and tar extraction. Disable all
// nested scripts and shims and retain only the verified executables.
if (pending.length) {
  const stage = fs.mkdtempSync(path.join(__dirname, '.native-'))
  try {
    fs.writeFileSync(path.join(stage, 'package.json'), '{"private":true}')
    // The global --allow-scripts option is invalid for a project install.
    // The temporary project is stricter and runs no package scripts at all.
    const env = { ...process.env }
    delete env.npm_config_allow_scripts
    execFileSync(process.execPath, [
      process.env.npm_execpath, 'install', '--no-global', '--prefix', stage, '--ignore-scripts',
      '--no-save', '--no-package-lock', '--no-bin-links', '--no-audit', '--no-fund',
      ...pending.map(({ native }) => native + '@' + version),
    ], { cwd: stage, env, stdio: 'inherit' })
    // Verify the complete selection before replacing either program. A
    // corrupt second archive must leave a working first program intact.
    const verified = pending.map(({ native, file, installed }) => {
      const binary = path.join(stage, 'node_modules', native, 'bin', file)
      if (!matches(binary, native)) throw new Error(`SHA256 mismatch for ${native}@${version}`)
      if (!windows) fs.chmodSync(binary, 0o755)
      return { binary, installed }
    })
    for (const { binary, installed } of verified) fs.renameSync(binary, installed)
  } finally {
    fs.rmSync(stage, { recursive: true, force: true })
  }
}
