// makensis for the tests of the installer: from electron-builder's cache (an installer build fetches
// it) or from MAKENSIS. `missing`: there is none here, or this is not Windows.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, readdirSync, statSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = fileURLToPath(new URL('.', import.meta.url))
/// electron-builder's own includes.
export const templates = join(process.env.NSIS_TEMPLATES ?? join(here, 'node_modules/app-builder-lib/templates/nsis'), 'include')
const cache = join(process.env.LOCALAPPDATA ?? '', 'electron-builder', 'Cache')
const inside = (dir) => (existsSync(dir) ? readdirSync(dir).map((name) => join(dir, name)) : [])
const folders = (dir) => (statSync(dir).isDirectory() ? inside(dir) : [])
/// `path` in a folder of the cache two levels down whose name starts with `name`.
const cached = (name, ...path) => inside(cache).flatMap(folders).filter((d) => basename(d).startsWith(name)).map((d) => join(d, ...path)).find(existsSync)
const makensis = process.env.MAKENSIS ?? cached('nsis-3', 'Bin', 'makensis.exe')
export const plugins = cached('nsis-resources', 'plugins', 'x86-unicode')
export const missing = process.platform !== 'win32' || !makensis || !plugins || !existsSync(templates)

/// `script` compiled, its file kept in `dir` as `name`.
export function compile(dir, name, script) {
  const file = join(dir, `${name}.nsi`)
  writeFileSync(file, '\ufeff' + script)
  const done = spawnSync(makensis, ['/V2', file], { encoding: 'utf8' })
  assert.equal(done.status, 0, done.stdout + done.stderr)
}
