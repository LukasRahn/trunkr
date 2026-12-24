// The installer over an install under the app's former name (`uninstallOlderApp` in
// build/installer.nsh), with electron-builder's own uninstall functions around it. Compiled into a
// setup that only runs those, against an uninstall entry of its own under HKCU and a stand-in for
// the older uninstaller that writes down how it was called. No real installer or uninstaller runs.
//
//   npm ci --prefix ci/installer && node --test ci/installer/takeover.test.mjs
//
// Windows only, with makensis from electron-builder's cache (an installer build fetches it) or from
// MAKENSIS; skipped without them.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = fileURLToPath(new URL('.', import.meta.url))
const templates = join(process.env.NSIS_TEMPLATES ?? join(here, 'node_modules/app-builder-lib/templates/nsis'), 'include')
const cache = join(process.env.LOCALAPPDATA ?? '', 'electron-builder', 'Cache')
const inside = (dir) => (existsSync(dir) ? readdirSync(dir).map((name) => join(dir, name)) : [])
/// `path` in a folder of the cache two levels down whose name starts with `name`.
const cached = (name, ...path) => inside(cache).flatMap(folders).filter((d) => basename(d).startsWith(name)).map((d) => join(d, ...path)).find(existsSync)
const folders = (dir) => (statSync(dir).isDirectory() ? inside(dir) : [])
const makensis = process.env.MAKENSIS ?? cached('nsis-3', 'Bin', 'makensis.exe')
const plugins = cached('nsis-resources', 'plugins', 'x86-unicode')
const missing = process.platform !== 'win32' || !makensis || !plugins || !existsSync(templates)

const KEY = `trunkr-takeover-test-${process.pid}`
const UNINSTALL = `HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${KEY}`
const reg = (...args) => spawnSync('reg', args, { encoding: 'utf8' })

/// The setup: what electron-builder's installSection.nsh runs before it unpacks the new files.
const SETUP = (dir) => `
Unicode true
Name "test"
OutFile "${dir}\\setup.exe"
RequestExecutionLevel user
SilentInstall silent
InstallDir "${dir}\\new"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"
!addincludedir "${templates}"
!addplugindir /x86-unicode "${plugins}"
!include "StdUtils.nsh"
Var appExe
Var installMode
!define isUpdated '"0" == "1"'
!define isDeleteAppData '"0" == "1"'
!define INSTALL_REGISTRY_KEY "Software\\${KEY}-own"
!define UNINSTALL_REGISTRY_KEY "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${KEY}-own"
!define OLDER_APP_KEY "${KEY}"
LangString uninstallFailed 1033 "failed"
LangString appCannotBeClosed 1033 "busy"
!include "${join(here, 'build', 'installer.nsh')}"
!include "installUtil.nsh"
Section
  InitPluginsDir
  StrCpy $installMode "CurrentUser"
  !insertmacro uninstallOldVersion SHELL_CONTEXT
  !insertmacro handleUninstallResult SHELL_CONTEXT
  FileOpen $0 "${dir}\\went-on" w
  FileClose $0
SectionEnd
`

/// The older uninstaller's stand-in: one line per call; while a file \`busy\` is there it takes that
/// away and fails, as one that finds a file in use.
const OLDER = (dir) => `
Unicode true
Name "older"
OutFile "${dir}\\old\\Uninstall Older.exe"
RequestExecutionLevel user
SilentInstall silent
Section
  FileOpen $0 "${dir}\\calls.txt" a
  FileSeek $0 0 END
  FileWriteUTF16LE $0 "$CMDLINE$\\r$\\n"
  FileClose $0
  IfFileExists "${dir}\\busy" 0 gone
    Delete "${dir}\\busy"
    SetErrorLevel 2
    Quit
  gone:
  DeleteRegKey HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${KEY}"
SectionEnd
`

function compile(dir, name, script) {
  const file = join(dir, `${name}.nsi`)
  writeFileSync(file, '\ufeff' + script)
  const done = spawnSync(makensis, ['/V2', file], { encoding: 'utf8' })
  assert.equal(done.status, 0, done.stdout + done.stderr)
}

test('an older install is removed by its own uninstaller, and no data with it', { skip: missing }, () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-takeover-'))
  const setup = () => {
    rmSync(join(dir, 'went-on'), { force: true })
    assert.equal(spawnSync(join(dir, 'setup.exe'), ['/S'], { timeout: 60_000 }).status, 0)
    assert.ok(existsSync(join(dir, 'went-on')), 'the install did not go on')
  }
  const calls = () => {
    const file = join(dir, 'calls.txt')
    return existsSync(file) ? readFileSync(file, 'utf16le').split('\r\n').filter(Boolean) : []
  }
  try {
    mkdirSync(join(dir, 'old'))
    compile(dir, 'older', OLDER(dir))
    compile(dir, 'setup', SETUP(dir))

    // Nothing to remove.
    setup()
    assert.deepEqual(calls(), [])

    // An entry whose uninstaller is gone stops nothing.
    reg('add', UNINSTALL, '/v', 'UninstallString', '/d', `"${dir}\\none.exe" /currentuser`, '/f')
    setup()
    assert.deepEqual(calls(), [])

    // The first try finds a file in use; the second one goes through.
    reg('add', UNINSTALL, '/v', 'UninstallString', '/d', `"${dir}\\old\\Uninstall Older.exe" /currentuser`, '/f')
    writeFileSync(join(dir, 'busy'), '')
    setup()
    assert.equal(calls().length, 2)
    for (const call of calls()) {
      assert.match(call, /older-uninstaller\.exe" +\/S \/KEEP_APP_DATA \/currentuser --updated _\?=/)
      assert.ok(call.endsWith(`_?=${dir}\\old`), call)
      assert.doesNotMatch(call, /delete/i)
    }
    assert.notEqual(reg('query', UNINSTALL).status, 0, 'its entry is still there')
    setup()
    assert.equal(calls().length, 2)
  } finally {
    reg('delete', UNINSTALL, '/f')
    rmSync(dir, { recursive: true, force: true })
  }
})
