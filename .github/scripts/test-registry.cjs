// Serve the tested archives on loopback. A file: install would bypass the
// registry resolution and script-permission checks used by npm users.
const assert = require('node:assert/strict')
const { execFileSync, spawn } = require('node:child_process')
const { createHash } = require('node:crypto')
const { chmodSync, createReadStream, readFileSync } = require('node:fs')
const { createServer } = require('node:http')

const [tag] = process.argv.slice(2)
const version = tag.slice(1)
const components = ['cyberhand-cli', 'cyberhand-harness']
const entries = [...components, 'cyberhand']
const targets = {
  'linux-x64-gnu': 'linux-x64', 'win32-x64': 'windows-x64',
  'darwin-arm64': 'macos-arm64', 'darwin-x64': 'macos-x64',
}
const levels = ['', '-v2', '-v3', '-v4']
const mac = process.platform === 'darwin'
const host = process.platform === 'linux' ? 'linux-x64-gnu' : process.platform + '-' + process.arch
const dist = 'target/dist/'
const hash = (algo, file, format) => createHash(algo).update(readFileSync(dist + file)).digest(format)

// Only the Windows CPU detector and CLI carry a toolchain suffix.
function nativePackage(name, target) {
  const abi = target === 'win32-x64' && name !== 'cyberhand-harness' ? '-msvc' : ''
  return name + '-' + target + abi
}

// Every selectable native package must be tied to exactly the corresponding
// release asset. This also checks packages above the runner's own CPU level.
const assets = new Map()
const probes = {}
for (const [target, platform] of Object.entries(targets)) {
  const ext = target === 'win32-x64' ? '.exe' : ''
  const apple = target.startsWith('darwin-')
  if (!apple) {
    const probe = nativePackage('cyberhand-cpu', target)
    probes[probe] = version
    assets.set(probe, 'cyberhand-cpu-' + platform + ext)
  }
  for (const name of components) {
    const program = name === 'cyberhand-cli' ? 'cyberhand' : name
    for (const level of apple ? [''] : levels) {
      assets.set(nativePackage(name, target) + level, program + '-' + platform + level + ext)
    }
  }
}
const hostProbe = nativePackage('cyberhand-cpu', host)
const detector = dist + assets.get(hostProbe)
if (process.platform === 'linux') chmodSync(detector, 0o755)
const cpu = mac ? 'v1' : execFileSync(detector, { encoding: 'utf8' }).trim()
assert.match(cpu, /^v[1-4]$/)
const suffix = cpu === 'v1' ? '' : '-' + cpu

const downloads = new Set()
const routes = new Map()
const tarballs = new Map()
const server = createServer((request, response) => {
  const data = routes.get(request.url)
  if (!data) return response.writeHead(404).end()
  if (request.url.endsWith('.tgz')) {
    // A Mac entry and its native archive share a package name. Track
    // the complete selection to catch an extra or wrong-architecture fetch.
    downloads.add(tarballs.get(request.url))
    // Stream the chosen files only. A runner need not retain every build
    // for both systems and all instruction sets in memory at once.
    createReadStream(dist + data).pipe(response)
  } else {
    response.end(data)
  }
})
server.listen(0, '127.0.0.1', () => {
  const registry = 'http://127.0.0.1:' + server.address().port
  const metadata = new Map()
  for (const name of [...entries, ...assets.keys()]) {
    const apple = name.match(/^(cyberhand-(?:cli|harness))-(darwin-(?:arm64|x64))$/)
    const registryName = apple ? apple[1] : name
    const label = apple ? apple[2] : 'latest'
    const variant = apple ? version.replace(/^([^-]+)(?:-(.+))?$/, (_, core, channel) =>
      core + '-0.' + (channel ? channel + '.' : '') + label) : version
    const file = registryName + '-' + variant + '.tgz'
    const manifest = JSON.parse(execFileSync('tar', ['-xOf', dist + file, 'package/package.json']))
    assert.equal(manifest.name, registryName)
    assert.equal(manifest.version, variant)
    if (name in probes) {
      assert.equal(manifest.bin, undefined)
    } else if (name === 'cyberhand') {
      assert.deepEqual(manifest.bin, {
        cyberhand: 'bin/cyberhand.cmd', ch: 'bin/cyberhand.cmd',
        'cyberhand-harness': 'bin/cyberhand-harness.cmd', chh: 'bin/cyberhand-harness.cmd',
      })
    } else {
      // Check both names even for a platform or level the runner cannot start.
      const cli = name.startsWith('cyberhand-cli')
      const program = cli ? 'cyberhand' : 'cyberhand-harness'
      let command = 'bin/' + program
      if (cli && name.includes('-win32-')) command += '.exe'
      else if (entries.includes(name) || name.includes('-win32-')) command += '.cmd'
      assert.deepEqual(manifest.bin, { [program]: command, [cli ? 'ch' : 'chh']: command })
    }
    if (entries.includes(name)) {
      assert.deepEqual(manifest.optionalDependencies, probes)
      const hashes = {}
      for (const [pkg, asset] of assets) {
        if (pkg.startsWith(name + '-') || pkg in probes) hashes[pkg] = hash('sha256', asset, 'hex')
      }
      assert.deepEqual(manifest.cyberhandSha256, hashes)
      // A reused build directory could silently ship one binary under
      // several CPU labels while all per-file checksums still matched.
      assert.equal(new Set(Object.values(hashes)).size, Object.keys(hashes).length,
        'Duplicate CPU builds for ' + name)
    } else {
      const linux = name.includes('-linux-x64-gnu')
      assert.deepEqual(manifest.os, [linux ? 'linux' : apple ? 'darwin' : 'win32'])
      assert.deepEqual(manifest.cpu, [name.endsWith('-arm64') ? 'arm64' : 'x64'])
      assert.deepEqual(manifest.libc, linux ? ['glibc'] : undefined)
      assert.equal(manifest.scripts, undefined)
    }
    const route = '/' + registryName + '/-/' + file
    manifest.dist = { integrity: 'sha512-' + hash('sha512', file, 'base64'), tarball: registry + route }
    routes.set(route, file)
    tarballs.set(route, name)
    const pack = metadata.get(registryName) ?? { name: registryName, versions: {}, 'dist-tags': {} }
    assert(!Object.hasOwn(pack.versions, variant))
    assert(!Object.hasOwn(pack['dist-tags'], label))
    pack.versions[variant] = manifest
    pack['dist-tags'][label] = variant
    metadata.set(registryName, pack)
  }
  for (const [name, pack] of metadata) routes.set('/' + name, JSON.stringify(pack))
  const test = spawn('pwsh', ['-NoProfile', '-File', '.github/scripts/test-install.ps1', tag, registry, cpu, targets[host]],
    { stdio: 'inherit' })
  test.on('exit', code => {
    server.close()
    process.exitCode = code ?? 1
    if (code === 0) {
      const native = components.map(name => nativePackage(name, host) + suffix)
      assert.deepEqual(downloads, new Set([...entries, ...(mac ? [] : [hostProbe]), ...native]))
      console.log('Downloaded packages:', [...downloads].sort().join(', '))
    }
  })
})
