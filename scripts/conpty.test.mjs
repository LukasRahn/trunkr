// scripts/conpty.mjs (#1152): it writes nothing but the pinned bytes.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { test } from 'node:test'
import { deflateRawSync } from 'node:zlib'

import { PINS, pinnedFiles, unzip } from './conpty.mjs'

/** A zip archive of `entries`, its local headers without sizes (as with a data descriptor). */
function zipOf(/** @type {{ name: string, data: Buffer, deflate?: boolean }[]} */ entries) {
  const parts = []
  const central = []
  let offset = 0
  for (const { name, data, deflate } of entries) {
    const body = deflate ? deflateRawSync(data) : data
    const named = Buffer.from(name)
    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(8, 6)
    local.writeUInt16LE(deflate ? 8 : 0, 8)
    local.writeUInt16LE(named.length, 26)
    const entry = Buffer.alloc(46)
    entry.writeUInt32LE(0x02014b50, 0)
    entry.writeUInt16LE(deflate ? 8 : 0, 10)
    entry.writeUInt32LE(body.length, 20)
    entry.writeUInt32LE(data.length, 24)
    entry.writeUInt16LE(named.length, 28)
    entry.writeUInt32LE(offset, 42)
    parts.push(local, named, body)
    central.push(entry, named)
    offset += 30 + named.length + body.length
  }
  const directory = Buffer.concat(central)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(entries.length, 8)
  end.writeUInt16LE(entries.length, 10)
  end.writeUInt32LE(directory.length, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...parts, directory, end])
}

const sha = (/** @type {string} */ algorithm, /** @type {Buffer} */ bytes, /** @type {any} */ as) =>
  createHash(algorithm).update(bytes).digest(as)

const dll = Buffer.from('the dll '.repeat(100))
const host = Buffer.from('the host')
const nupkg = zipOf([
  { name: 'Microsoft.Windows.Console.ConPTY.nuspec', data: Buffer.from('<package/>') },
  { name: 'runtimes/win-x64/native/conpty.dll', data: dll, deflate: true },
  { name: 'build/native/runtimes/x64/OpenConsole.exe', data: host },
])
const pins = (/** @type {Partial<Record<string, string>>} */ change = {}) => ({
  package: 'Microsoft.Windows.Console.ConPTY',
  version: '1.0.0',
  sha512: change.sha512 ?? sha('sha512', nupkg, 'base64'),
  files: {
    x64: [
      { name: 'conpty.dll', path: 'runtimes/win-x64/native/conpty.dll', sha256: change.dll ?? sha('sha256', dll, 'hex') },
      { name: 'OpenConsole.exe', path: change.path ?? 'build/native/runtimes/x64/OpenConsole.exe', sha256: sha('sha256', host, 'hex') },
    ],
  },
})

test('unzip takes the entries asked for, stored or deflated, and nothing else', () => {
  const found = unzip(nupkg, ['runtimes/win-x64/native/conpty.dll', 'build/native/runtimes/x64/OpenConsole.exe'])
  assert.deepEqual([...found.keys()].sort(), ['build/native/runtimes/x64/OpenConsole.exe', 'runtimes/win-x64/native/conpty.dll'])
  assert.deepEqual(found.get('runtimes/win-x64/native/conpty.dll'), dll)
  assert.deepEqual(found.get('build/native/runtimes/x64/OpenConsole.exe'), host)
  assert.throws(() => unzip(Buffer.from('not a zip'), []), /not a zip archive/)
})

test('the pinned files come out only when the package and every file are as pinned', () => {
  const files = pinnedFiles(nupkg, 'x64', pins())
  assert.deepEqual(files, [{ name: 'conpty.dll', bytes: dll }, { name: 'OpenConsole.exe', bytes: host }])
  assert.throws(() => pinnedFiles(nupkg, 'x64', pins({ sha512: sha('sha512', dll, 'base64') })), /SHA-512/)
  assert.throws(() => pinnedFiles(nupkg, 'x64', pins({ dll: sha('sha256', host, 'hex') })), /conpty\.dll has SHA-256/)
  assert.throws(() => pinnedFiles(nupkg, 'x64', pins({ dll: '' })), /conpty\.dll has SHA-256 .*\(none\)/)
  assert.throws(() => pinnedFiles(nupkg, 'x64', pins({ path: 'x64/OpenConsole.exe' })), /not in the package/)
  assert.throws(() => pinnedFiles(nupkg, 'arm64', pins()), /no files are pinned for arm64/)
})

test('crates/term/conpty.json pins the package and both files of each build', () => {
  assert.match(PINS.version, /^\d+\.\d+\.\d+$/)
  assert.equal(Buffer.from(PINS.sha512, 'base64').length, 64)
  for (const arch of ['x64', 'arm64']) {
    assert.deepEqual(PINS.files[arch].map((/** @type {{ name: string }} */ f) => f.name), ['conpty.dll', 'OpenConsole.exe'])
    for (const file of PINS.files[arch]) assert.match(file.sha256, /^[0-9a-f]{64}$/, `${arch} ${file.name}`)
  }
})
