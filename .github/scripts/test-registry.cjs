// Serve the tested archives on loopback. A file: install would bypass the
// registry resolution and script-permission checks used by npm users.
const assert = require('node:assert/strict')
const { execFileSync, spawn } = require('node:child_process')
const { createHash } = require('node:crypto')
const { chmodSync, createReadStream, readFileSync, writeFileSync } = require('node:fs')
const { createServer } = require('node:http')
const path = require('node:path')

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

// The primary run verifies every tier. Each Mac run tests just its two
// native archives with the three entries that users can already install.
const assets = new Map()
const probes = {}
for (const [target, platform] of Object.entries(targets)) {
  const ext = target === 'win32-x64' ? '.exe' : ''
  const apple = target.startsWith('darwin-')
  if (apple && target !== host) continue
  if (!apple) {
    const probe = nativePackage('cyberhand-cpu', target)
    probes[probe] = version
    if (mac) continue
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
const server = createServer((request, response) => {
  const data = routes.get(request.url)
  if (!data) return response.writeHead(404).end()
  if (request.url.endsWith('.tgz')) {
    downloads.add(request.url.split('/')[1])
    // Stream the chosen files only. A runner need not retain every build
    // for both systems and all instruction sets in memory at once.
    createReadStream(dist + data).pipe(response)
  } else {
    response.end(data)
  }
})
server.listen(0, '127.0.0.1', () => {
  const registry = 'http://127.0.0.1:' + server.address().port
  for (const name of [...entries, ...assets.keys()]) {
    const file = name + '-' + version + '.tgz'
    const manifest = JSON.parse(execFileSync('tar', ['-xOf', dist + file, 'package/package.json']))
    assert.equal(manifest.name, name)
    assert.equal(manifest.version, version)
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
      if (mac) {
        // Pinning placeholder digests here would make later uploads unusable.
        assert.ok(!Object.keys(manifest.cyberhandSha256).some(pkg => pkg.includes('-darwin-')))
      } else {
        const hashes = {}
        for (const [pkg, asset] of assets) {
          if (pkg.startsWith(name + '-') || pkg in probes) hashes[pkg] = hash('sha256', asset, 'hex')
        }
        assert.deepEqual(manifest.cyberhandSha256, hashes)
        // A reused build directory could silently ship one binary under
        // several CPU labels while all per-file checksums still matched.
        assert.equal(new Set(Object.values(hashes)).size, Object.keys(hashes).length,
          'Duplicate CPU builds for ' + name)
      }
    } else {
      const linux = name.includes('-linux-x64-gnu')
      const apple = name.includes('-darwin-')
      assert.deepEqual(manifest.os, [linux ? 'linux' : apple ? 'darwin' : 'win32'])
      assert.deepEqual(manifest.cpu, [name.endsWith('-arm64') ? 'arm64' : 'x64'])
      assert.deepEqual(manifest.libc, linux ? ['glibc'] : undefined)
      assert.equal(manifest.scripts, undefined)
    }
    const route = '/' + name + '/-/' + file
    manifest.dist = { integrity: 'sha512-' + hash('sha512', file, 'base64'), tarball: registry + route }
    routes.set(route, file)
    routes.set('/' + name, JSON.stringify({
      name, versions: { [version]: manifest }, 'dist-tags': { latest: version },
    }))
  }
  const env = { ...process.env }
  if (mac) {
    // The checksum is staged but intentionally not public before these
    // tests. Serve only the expected tag/architecture to the unmodified
    // entry installer. No test URL or verification bypass ships to users.
    const file = 'SHA256SUMS-' + targets[host]
    const url = `https://github.com/MoYeRanqianzhi/CyberHand/releases/download/${tag}/${file}`
    writeFileSync(dist + 'curl', `#!/bin/sh
for last do :; done
[ "$last" = "${url}" ] || exit 22
cat "$(dirname "$0")/${file}"
`, { mode: 0o755 })
    env.PATH = path.resolve(dist) + path.delimiter + env.PATH
  }
  const test = spawn('pwsh', ['-NoProfile', '-File', '.github/scripts/test-install.ps1', tag, registry, cpu, targets[host]],
    { stdio: 'inherit', env })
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
