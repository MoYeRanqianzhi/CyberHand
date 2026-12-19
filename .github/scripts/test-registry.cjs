// Serve only the two packed tarballs on loopback. npm matches script
// permissions against the registry URL, so a file: install cannot test
// the same --allow-scripts commands users run against npmjs.org.
const { createServer } = require('node:http')
const { createHash } = require('node:crypto')
const { readFileSync } = require('node:fs')
const { execFileSync, spawn } = require('node:child_process')
const assert = require('node:assert/strict')

const [tag] = process.argv.slice(2)
const version = tag.slice(1)
const routes = new Map()
const server = createServer((request, response) => {
  const data = routes.get(request.url)
  if (!data) response.writeHead(404)
  response.end(data)
})
server.listen(0, '127.0.0.1', () => {
  const registry = 'http://127.0.0.1:' + server.address().port
  for (const name of ['cyberhand-cli', 'cyberhand-harness']) {
    const file = name + '-' + version + '.tgz'
    const path = 'target/dist/' + file
    const manifest = JSON.parse(execFileSync('tar', ['-xOf', path, 'package/package.json']))
    assert.equal(manifest.name, name)
    assert.equal(manifest.version, version)
    const bytes = readFileSync(path)
    const route = '/' + name + '/-/' + file
    manifest.dist = {
      integrity: 'sha512-' + createHash('sha512').update(bytes).digest('base64'),
      tarball: registry + route,
    }
    routes.set(route, bytes)
    routes.set('/' + name, JSON.stringify({
      name, versions: { [version]: manifest }, 'dist-tags': { latest: version },
    }))
  }
  const test = spawn('pwsh', ['-NoProfile', '-File', '.github/scripts/test-install.ps1', tag, registry],
    { stdio: 'inherit' })
  test.on('exit', code => {
    server.close()
    process.exitCode = code ?? 1
  })
})
