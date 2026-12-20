import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { Buffer } from 'node:buffer'
import { Readable } from 'node:stream'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)

test('Electron Builder ASAR stream and literal-brace root exclusion', async () => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), 'ocp-asar-security-'))
  try {
    const { AsarPackager } = require('app-builder-lib/out/asar/asarUtil')
    const asar = await import('@electron/asar')
    const a = new AsarPackager({}, { resourcePath: d })
    const content = Buffer.from('ocp-fixture')
    await a.executeElectronAsar([
      { type: 'directory', path: 'src', unpacked: false },
      { type: 'file', path: 'src/main.js', unpacked: false, stat: { mode: 33188, size: content.length }, streamGenerator: () => Readable.from(content) },
    ])
    const archive = path.join(d, 'app.asar')
    assert.equal(asar.extractFile(archive, 'src/main.js').toString(), 'ocp-fixture')
    const src = path.join(d, 'fixture{safe}')
    fs.mkdirSync(src)
    fs.writeFileSync(path.join(src, 'keep.txt'), 'keep')
    fs.writeFileSync(path.join(src, 'exclude.txt'), 'exclude')
    const { glob } = createRequire(require.resolve('@electron/asar'))('glob')
    assert.deepEqual(await glob('**/*', { cwd: src, ignore: path.join(src, 'exclude.txt').replaceAll('\\', '/'), nodir: true }), ['keep.txt'])
  } finally { fs.rmSync(d, { recursive: true, force: true }) }
})

test('temp cleanup preserves literal siblings and junction target', async () => {
  const temp = require('temp').track()
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'ocp-temp-security-'))
  try {
    const fixture = path.join(root, 'root{literal}')
    fs.mkdirSync(fixture)
    const sentinel = path.join(fixture, 'keep.txt')
    fs.writeFileSync(sentinel, 'keep')
    const file = temp.openSync({ dir: fixture, prefix: 'file{literal}-' })
    fs.closeSync(file.fd)
    const dir = temp.mkdirSync({ dir: fixture, prefix: 'dir{literal}-' })
    fs.writeFileSync(path.join(dir, 'nested.txt'), 'fixture')
    assert.deepEqual(temp.cleanupSync(), { files: 1, dirs: 1 })
    assert.equal(fs.existsSync(file.path), false)
    assert.equal(fs.existsSync(dir), false)
    assert.equal(fs.readFileSync(sentinel, 'utf8'), 'keep')
    const file2 = await temp.open({ dir: fixture, prefix: 'file-' })
    fs.closeSync(file2.fd)
    const dir2 = await temp.mkdir({ dir: fixture, prefix: 'dir-' })
    const external = path.join(root, 'outside')
    fs.mkdirSync(external)
    const outside = path.join(external, 'sentinel.txt')
    fs.writeFileSync(outside, 'preserved')
    fs.symlinkSync(external, path.join(dir2, 'link'), process.platform === 'win32' ? 'junction' : 'dir')
    assert.deepEqual(await temp.cleanup(), { files: 1, dirs: 1 })
    assert.equal(fs.existsSync(file2.path), false)
    assert.equal(fs.existsSync(dir2), false)
    assert.equal(fs.readFileSync(outside, 'utf8'), 'preserved')
    assert.equal(fs.readFileSync(sentinel, 'utf8'), 'keep')
    assert.deepEqual(await temp.cleanup(), { files: 0, dirs: 0 })
  } finally {
    temp.track(false)
    fs.rmSync(root, { recursive: true, force: true })
  }
})
