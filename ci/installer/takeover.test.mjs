// The installer over an install under the app's former name (`waitForOlderApp`, `uninstallOlderApp`
// and `followOlderAppsMode` in build/installer.nsh), with electron-builder's own uninstall functions
// around it. Compiled into a setup that only runs those, against an uninstall entry of its own under
// HKCU and stand-ins for the older app and its uninstaller, which writes down how it was called. No
// real installer or uninstaller runs. And the look whether the app is open (build/app-running.nsh).
//
//   npm ci --prefix ci/installer && node --test ci/installer/takeover.test.mjs
//
// Windows only, with makensis from electron-builder's cache (an installer build fetches it) or from
// MAKENSIS; skipped without them.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { stored } from '../names.mjs'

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
const UNINSTALL_KEYS = 'Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall'
const UNINSTALL = `HKCU\\${UNINSTALL_KEYS}\\${KEY}`
const OLDER_EXE = `${stored('OLD_APP')}.exe`
const reg = (...args) => spawnSync('reg', args, { encoding: 'utf8' })

/// The setup: the question before the page that installs, then what electron-builder's
/// installSection.nsh runs before it unpacks the new files.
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
  !insertmacro waitForOlderApp SHELL_CONTEXT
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

/// The older app, open.
const OPEN = (dir) => `
Unicode true
Name "open"
OutFile "${dir}\\old\\${OLDER_EXE}"
RequestExecutionLevel user
SilentInstall silent
Section
  Sleep 60000
SectionEnd
`

/// The setup's start with the older app's entry `key`: which mode it takes, by the installs of this
/// app the environment names. It only reads the registry.
const MODE = (dir, key) => `
Unicode true
Name "mode"
OutFile "${dir}\\mode.exe"
RequestExecutionLevel user
!include "LogicLib.nsh"
!include "x64.nsh"
!define OLDER_APP_KEY "${key}"
!include "${join(here, 'build', 'installer.nsh')}"
Var installMode
Var hasPerUserInstallation
Var hasPerMachineInstallation
!macro setInstallModePerAllUsers
  StrCpy $installMode "all"
!macroend
Function .onInit
  SetRegView 64
  ReadEnvStr $hasPerUserInstallation PER_USER
  ReadEnvStr $hasPerMachineInstallation PER_MACHINE
  StrCpy $installMode "CurrentUser"
  !insertmacro followOlderAppsMode
  FileOpen $0 "${dir}\\mode" w
  FileWrite $0 "$installMode $hasPerMachineInstallation"
  FileClose $0
  Quit
FunctionEnd
Section
SectionEnd
`

/// The installer's and the uninstaller's look whether the app is open, in `$INSTDIR`: 0 says it is.
const RUNNING = (dir) => `
Unicode true
Name "running"
OutFile "${dir}\\running.exe"
RequestExecutionLevel user
SilentInstall silent
InstallDir "${dir}\\new"
!include "LogicLib.nsh"
!addincludedir "${templates}"
!addplugindir /x86-unicode "${plugins}"
!define OLDER_APP_KEY "${KEY}"
!include "${join(here, 'build', 'installer.nsh')}"
!include "allowOnlyOneInstallerInstance.nsh"
!insertmacro customHeader
Var CmdPath
Var PowerShellPath
Section
  StrCpy $CmdPath "$SYSDIR\\cmd.exe"
  StrCpy $PowerShellPath "$SYSDIR\\WindowsPowerShell\\v1.0\\powershell.exe"
  !insertmacro IS_POWERSHELL_AVAILABLE
  !insertmacro FIND_PROCESS "Trunkr.exe" $R0
  FileOpen $0 "${dir}\\found" w
  FileWrite $0 "$IsPowerShellAvailable $R0"
  FileClose $0
SectionEnd
`

function compile(dir, name, script) {
  const file = join(dir, `${name}.nsi`)
  writeFileSync(file, '\ufeff' + script)
  const done = spawnSync(makensis, ['/V2', file], { encoding: 'utf8' })
  assert.equal(done.status, 0, done.stdout + done.stderr)
}

test('an older install is removed by its own uninstaller, and no data with it', { skip: missing }, async () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-takeover-'))
  const wentOn = () => {
    rmSync(join(dir, 'went-on'), { force: true })
    const { status } = spawnSync(join(dir, 'setup.exe'), ['/S'], { timeout: 60_000 })
    const went = existsSync(join(dir, 'went-on'))
    // 2: ended by itself.
    assert.equal(status, went ? 0 : 2)
    return went
  }
  const setup = () => assert.ok(wentOn(), 'the install did not go on')
  let open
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

    // It is open: the setup asks to close it, and a Cancel (the test's answer, as it is silent)
    // ends the setup before anything is removed.
    reg('add', UNINSTALL, '/v', 'UninstallString', '/d', `"${dir}\\old\\Uninstall Older.exe" /currentuser`, '/f')
    compile(dir, 'open', OPEN(dir))
    open = spawn(join(dir, 'old', OLDER_EXE), { stdio: 'ignore' })
    await once(open, 'spawn')
    assert.equal(wentOn(), false, 'the install went on with the older app open')
    assert.deepEqual(calls(), [])
    assert.equal(open.exitCode, null, 'the older app was ended')
    open.kill()
    await once(open, 'exit')

    // Closed, it goes on. The first try finds a file in use; the second one goes through.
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
    open?.kill()
    reg('delete', UNINSTALL, '/f')
    rmSync(dir, { recursive: true, force: true })
  }
})

test('the app is found open, also as the only program that runs from its folder', { skip: missing }, async () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-running-'))
  const found = () => {
    assert.equal(spawnSync(join(dir, 'running.exe'), ['/S'], { timeout: 60_000 }).status, 0)
    return readFileSync(join(dir, 'found'), 'utf8')
  }
  // Sleeps a minute from `folder`.
  const start = async (folder) => {
    const program = spawn(join(dir, folder, OLDER_EXE), { stdio: 'ignore' })
    await once(program, 'spawn')
    return program
  }
  const open = []
  try {
    for (const folder of ['old', 'new', 'new beside']) mkdirSync(join(dir, folder))
    compile(dir, 'open', OPEN(dir))
    for (const folder of ['new', 'new beside']) copyFileSync(join(dir, 'old', OLDER_EXE), join(dir, folder, OLDER_EXE))
    compile(dir, 'running', RUNNING(dir))
    open.push(await start('new beside'))
    assert.equal(found(), '0 1')
    open.push(await start('new'))
    assert.equal(found(), '0 0')
    open.push(await start('new'))
    assert.equal(found(), '0 0')
  } finally {
    await Promise.all(open.map((program) => (program.kill(), once(program, 'exit'))))
    rmSync(dir, { recursive: true, force: true })
  }
})

// Any program installed for all users stands in for the older app: the setup's start only looks
// whether the entry is there.
const forAll = (() => {
  const keys = reg('query', `HKLM\\${UNINSTALL_KEYS}`, '/reg:64').stdout?.split('\r\n').filter(Boolean) ?? []
  return keys.map((key) => key.slice(key.lastIndexOf('\\') + 1)).find((key) =>
    reg('query', `HKLM\\${UNINSTALL_KEYS}\\${key}`, '/v', 'UninstallString', '/reg:64').status === 0 &&
    reg('query', `HKCU\\${UNINSTALL_KEYS}\\${key}`).status !== 0)
})()

test('an older install for all users is followed by one for all users', { skip: missing || !forAll }, () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-takeover-'))
  const mode = (args, PER_USER, PER_MACHINE) => {
    assert.ok(spawnSync(join(dir, 'mode.exe'), args, { env: { ...process.env, PER_USER, PER_MACHINE }, timeout: 60_000 }).status !== null)
    return readFileSync(join(dir, 'mode'), 'utf8')
  }
  try {
    compile(dir, 'mode', MODE(dir, forAll))
    // A silent install elevates by the flag, any other one has the choice made on its page.
    assert.equal(mode(['/S'], '0', '0'), 'CurrentUser 1')
    assert.equal(mode([], '0', '0'), 'all 0')
    // This app is installed already, or the command line said for whom.
    assert.equal(mode(['/S'], '1', '0'), 'CurrentUser 0')
    // No older app for all users.
    compile(dir, 'mode', MODE(dir, KEY))
    assert.equal(mode(['/S'], '0', '0'), 'CurrentUser 0')
    assert.equal(mode([], '0', '0'), 'CurrentUser 0')
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
