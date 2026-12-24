// Microsoft's pseudoconsole (#1152): conpty.dll and the OpenConsole.exe it starts, out of the NuGet
// package crates/term/conpty.json pins, into each folder named. The package is checked against its
// SHA-512 and each file against its SHA-256 before anything is written. The app and the holder load
// them only from beside their own exe and only as pinned (crates/term/src/conpty.rs); without them
// a pty runs on Windows' own pseudoconsole, which joins rows a program filled exactly once a pane
// gets wider.
//
// CI and the release run it; on a Windows PC run it once, so a local build and its tests find them:
//
//   node scripts/conpty.mjs target/debug target/release
//
// Usage: node scripts/conpty.mjs [--arch x64|arm64] <folder>...   (the arch: this node's by default)
//
// node: builtins only.
// @ts-check

import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { inflateRawSync } from 'node:zlib'

export const PINS = JSON.parse(
  readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'crates', 'term', 'conpty.json'), 'utf8'),
)

/**
 * The entries of zip archive `zip` that `wanted` names, by name. Sizes and offsets come from the
 * central directory: a package's local headers may leave the sizes to a data descriptor.
 * @param {Buffer} zip
 * @param {string[]} wanted
 * @returns {Map<string, Buffer>}
 */
export function unzip(zip, wanted) {
  const end = zip.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]))
  if (end < 0 || end + 22 > zip.length) throw new Error('not a zip archive')
  const count = zip.readUInt16LE(end + 10)
  let at = zip.readUInt32LE(end + 16)
  const found = new Map()
  for (let i = 0; i < count; i++) {
    if (zip.readUInt32LE(at) !== 0x02014b50) throw new Error('a broken central directory')
    const method = zip.readUInt16LE(at + 10)
    const size = zip.readUInt32LE(at + 20)
    const nameLength = zip.readUInt16LE(at + 28)
    const local = zip.readUInt32LE(at + 42)
    const name = zip.toString('utf8', at + 46, at + 46 + nameLength)
    at += 46 + nameLength + zip.readUInt16LE(at + 30) + zip.readUInt16LE(at + 32)
    if (!wanted.includes(name)) continue
    if (zip.readUInt32LE(local) !== 0x04034b50) throw new Error(`${name}: a broken local header`)
    const start = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28)
    const data = zip.subarray(start, start + size)
    if (method === 0) found.set(name, Buffer.from(data))
    else if (method === 8) found.set(name, inflateRawSync(data))
    else throw new Error(`${name}: compression method ${method}`)
  }
  return found
}

/**
 * The pinned files for `arch` out of package `nupkg`, each checked: refused unless the package has
 * the pinned SHA-512 and every file its pinned SHA-256.
 * @param {Buffer} nupkg
 * @param {string} arch
 * @param {typeof PINS} pins
 * @returns {{ name: string, bytes: Buffer }[]}
 */
export function pinnedFiles(nupkg, arch, pins = PINS) {
  const files = pins.files[arch]
  if (!files) throw new Error(`no files are pinned for ${arch}`)
  const sha512 = createHash('sha512').update(nupkg).digest('base64')
  if (sha512 !== pins.sha512) throw new Error(`the package has SHA-512 ${sha512}, not the pinned ${pins.sha512}`)
  const entries = unzip(nupkg, files.map((/** @type {{ path: string }} */ f) => f.path))
  const found = files.map((/** @type {{ name: string, path: string, sha256: string }} */ file) => {
    const bytes = entries.get(file.path)
    if (!bytes) throw new Error(`${file.path} is not in the package`)
    const sha256 = createHash('sha256').update(bytes).digest('hex')
    console.log(`${arch} ${file.name} ${sha256}`)
    return { name: file.name, bytes, sha256, pinned: file.sha256 }
  })
  for (const { name, sha256, pinned } of found) {
    if (sha256 !== pinned) throw new Error(`${name} has SHA-256 ${sha256}, not the pinned ${pinned || '(none)'}`)
  }
  return found.map(({ name, bytes }) => ({ name, bytes }))
}

async function main(/** @type {string[]} */ argv) {
  let arch = process.arch === 'arm64' ? 'arm64' : 'x64'
  const folders = []
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--arch') arch = argv[++i]
    else folders.push(argv[i])
  }
  if (!folders.length) throw new Error('usage: node scripts/conpty.mjs [--arch x64|arm64] <folder>...')
  const id = PINS.package.toLowerCase()
  const url = `https://api.nuget.org/v3-flatcontainer/${id}/${PINS.version}/${id}.${PINS.version}.nupkg`
  const response = await fetch(url)
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`)
  const files = pinnedFiles(Buffer.from(await response.arrayBuffer()), arch)
  for (const folder of folders) {
    mkdirSync(folder, { recursive: true })
    for (const { name, bytes } of files) {
      // Whole or not at all: a file cut short would only be refused at the app's start.
      const target = resolve(folder, name)
      writeFileSync(`${target}.part`, bytes)
      renameSync(`${target}.part`, target)
      console.log(`${target}`)
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main(process.argv.slice(2)).catch((e) => {
    console.error(`conpty: ${e.message}`)
    process.exit(1)
  })
}
