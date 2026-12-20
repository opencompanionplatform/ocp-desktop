import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import os from 'node:os'
import http from 'node:http'
import crypto from 'node:crypto'
import { execFile } from 'node:child_process'
import { createRequire } from 'node:module'
import { Buffer } from 'node:buffer'
import process from 'node:process'

const require = createRequire(import.meta.url)
const tar = require('tar')
const gyp = path.join(path.dirname(require.resolve('node-gyp/package.json')), 'bin', 'node-gyp.js')
const sha = b => crypto.createHash('sha256').update(b).digest('hex')

test('patched node-gyp accepts verified headers and rejects wrong checksums', { timeout: 60000 }, async () => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), 'ocp-gyp-checksum-'))
  const version = '22.21.1'
  const folder = path.join(d, 'node-v' + version)
  let server
  try {
    fs.mkdirSync(path.join(folder, 'include', 'node'), { recursive: true })
    fs.writeFileSync(path.join(folder, 'include', 'node', 'sample.h'), 'fixture only')
    fs.writeFileSync(path.join(folder, 'excluded.txt'), 'not a header')
    const archive = path.join(d, 'fixture.tgz')
    await tar.create({ file: archive, cwd: d, gzip: true }, ['node-v' + version])
    const data = fs.readFileSync(archive)
    const lib = Buffer.from('test only not executable')
    let bad = false
    const requests = []
    server = http.createServer((req, res) => {
      requests.push(req.url)
      let body
      if (req.url.endsWith('headers.tar.gz')) body = data
      else if (req.url.endsWith('node.lib')) body = lib
      else if (req.url.endsWith('SHASUMS256.txt')) {
        body = Buffer.from((bad ? '0'.repeat(64) : sha(data)) + '  node-v' + version + '-headers.tar.gz\n' + sha(lib) + '  win-x64/node.lib\n')
      } else {
        res.writeHead(404)
        res.end()
        return
      }
      res.setHeader('Content-Length', body.length)
      res.end(body)
    })
    await new Promise((resolve, reject) => {
      server.once('error', reject)
      server.listen(0, '127.0.0.1', resolve)
    })
    for (const mode of ['valid', 'invalid']) {
      bad = mode === 'invalid'
      const target = path.join(d, mode)
      const args = [gyp, 'install', '--target=' + version, '--arch=x64', '--devdir=' + target,
        '--dist-url=http://127.0.0.1:' + server.address().port, '--loglevel=verbose']
      const result = await new Promise(resolve => {
        execFile(process.execPath, args, { timeout: 20000, maxBuffer: 2000000 }, (err, stdout, stderr) => {
          resolve({ code: err ? err.code : 0, log: stdout + '\n' + stderr })
        })
      })
      const header = path.join(target, version, 'include', 'node', 'sample.h')
      if (!bad) {
        assert.equal(result.code, 0, result.log.slice(-2000))
        assert.equal(fs.readFileSync(header, 'utf8'), 'fixture only')
        assert.equal(fs.existsSync(path.join(target, version, 'excluded.txt')), false)
      } else {
        assert.notEqual(result.code, 0)
        assert.match(result.log, /checksum.*not match/i)
        assert.equal(fs.existsSync(header), false)
      }
    }
    assert.equal(requests.filter(p => p.endsWith('headers.tar.gz')).length, 2)
  } finally {
    if (server?.listening) await new Promise(resolve => server.close(resolve))
    fs.rmSync(d, { recursive: true, force: true })
  }
})
