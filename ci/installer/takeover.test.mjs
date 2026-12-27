// Parts of the installer and the uninstaller (build/installer.nsh), each compiled into a small program
// with electron-builder's own functions around it: the setup over an install under the app's former
// name (`waitForOlderApp`, `uninstallOlderApp` and `followOlderAppsMode`), and what a setup or an
// uninstaller for all users leaves alone. That one has an administrator's rights, which no test asks
// for. They work against uninstall entries of their own under HKCU and stand-ins for the older app and
// its uninstaller, which writes down how it was called. No real installer or uninstaller runs: whole
// ones are in setup.test.mjs.
//
//   npm ci --prefix ci/installer && node --test ci/installer/takeover.test.mjs
//
// Windows only, and skipped where nsis.mjs finds no makensis.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { stored } from '../names.mjs'
import { compile, missing, plugins, templates } from './nsis.mjs'

const here = fileURLToPath(new URL('.', import.meta.url))
const KEY = `trunkr-takeover-test-${process.pid}`
const UNINSTALL_KEYS = 'Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall'
const UNINSTALL = `HKCU\\${UNINSTALL_KEYS}\\${KEY}`
const OLDER_EXE = `${stored('OLD_APP')}.exe`
const reg = (...args) => spawnSync('reg', args, { encoding: 'utf8' })

const DEFINES = `
!define APP_EXECUTABLE_FILENAME "Trunkr.exe"
!define UNINSTALL_FILENAME "Uninstall Trunkr.exe"
!define PRODUCT_NAME "Trunkr"
!define APP_PACKAGE_NAME "trunkr-takeover-test"
!define OLDER_APP_KEY "${KEY}"
!define INSTALL_REGISTRY_KEY "Software\\${KEY}-own"
!define UNINSTALL_REGISTRY_KEY "${UNINSTALL_KEYS}\\${KEY}-own"
!define isUpdated '"0" == "1"'
`

/// The setup: the questions before the page that installs, then what electron-builder's
/// installSection.nsh runs before it unpacks the new files, and its copy of the setup.
const SETUP = (dir, mode = 'CurrentUser') => `
Unicode true
Name "test"
OutFile "${dir}\\setup-${mode}.exe"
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
!define isDeleteAppData '"0" == "1"'
${DEFINES}
LangString uninstallFailed 1033 "failed"
LangString appCannotBeClosed 1033 "busy"
LangString appRunning 1033 "open"
LangString appClosing 1033 "closing"
!include "${join(here, 'build', 'installer.nsh')}"
!insertmacro ownPrograms ""
!include "installUtil.nsh"
Section
  InitPluginsDir
  StrCpy $installMode "${mode}"
  \${If} $installMode == "all"
    SetShellVarContext all
    \${GetParameters} $0
    \${If} $0 == "/ask"
      !insertmacro waitForUninstall "\${OLDER_APP_UNINSTALL}" "\${OLDER_APP_NAME}"
      !insertmacro waitForUninstall "\${UNINSTALL_REGISTRY_KEY}" "\${PRODUCT_NAME}"
    \${EndIf}
  \${EndIf}
  !insertmacro waitForOlderApp
  !insertmacro customCheckAppRunning
  !insertmacro uninstallOldVersion SHELL_CONTEXT
  !insertmacro handleUninstallResult SHELL_CONTEXT
  \${If} $installMode == "all"
    !insertmacro uninstallOldVersion HKEY_CURRENT_USER
    !insertmacro handleUninstallResult HKEY_CURRENT_USER
    SetShellVarContext current
  \${EndIf}
  !insertmacro copyFile "$EXEPATH" "$LOCALAPPDATA\\\${APP_PACKAGE_NAME}-updater\\installer.exe"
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
/// app the environment names, and where a silent one ends as the folder holds something else. With
/// `ADMIN` it has an administrator's rights, as far as it can tell. It only reads the registry.
const MODE = (dir, key) => `
Unicode true
Name "mode"
OutFile "${dir}\\mode.exe"
RequestExecutionLevel user
!include "LogicLib.nsh"
!include "x64.nsh"
!addincludedir "${templates}"
!addplugindir /x86-unicode "${plugins}"
Var admin
!define UAC_IsAdmin '"$admin" == "1"'
${DEFINES.replace(KEY, key)}
Var updated
!undef isUpdated
!define isUpdated '"$updated" == "1"'
!include "${join(here, 'build', 'installer.nsh')}"
!insertmacro strangerInFolder
Var installMode
Var hasPerUserInstallation
Var hasPerMachineInstallation
!macro setInstallModePerAllUsers
  StrCpy $installMode "all"
  StrCpy $INSTDIR "${dir}\\for all"
!macroend
Function .onInit
  SetRegView 64
  ReadEnvStr $admin ADMIN
  ReadEnvStr $updated UPDATED
  ReadEnvStr $hasPerUserInstallation PER_USER
  ReadEnvStr $hasPerMachineInstallation PER_MACHINE
  StrCpy $installMode "CurrentUser"
  StrCpy $INSTDIR "${dir}\\for me"
  !insertmacro followOlderAppsMode
  !insertmacro updateThisUsersApp
  !insertmacro checkSilentFolder
  FileOpen $0 "${dir}\\mode" w
  FileWrite $0 "$installMode $hasPerMachineInstallation"
  FileClose $0
  Quit
FunctionEnd
Section
SectionEnd
`

/// How many of the app's programs run from the folder that `/D=` names. It has the app's name itself.
const RUNNING = (dir) => `
Unicode true
Name "running"
OutFile "${dir}\\Trunkr.exe"
RequestExecutionLevel user
SilentInstall silent
!include "LogicLib.nsh"
${DEFINES}
!include "${join(here, 'build', 'installer.nsh')}"
!insertmacro ownPrograms ""
Section
  Push ""
  Call ownPrograms
  SetErrorLevel $R0
SectionEnd
`

/// The uninstaller's part before the files go (`customUnInstall`), for an install in `mode`.
const UNINSTALL_PART = (dir, mode) => `
Unicode true
Name "part"
OutFile "${dir}\\part-${mode}.exe"
RequestExecutionLevel user
SilentInstall silent
InstallDir "${dir}\\new"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
Var installMode
${DEFINES}
!include "${join(here, 'build', 'installer.nsh')}"
Section
  StrCpy $installMode "${mode}"
  !insertmacro customUnInstall
SectionEnd
`

/// The environment with a home of its own in `dir`: Windows takes a program's folders from there.
function homeIn(dir) {
  const local = join(dir, 'home', 'AppData', 'Local')
  mkdirSync(local, { recursive: true })
  return { ...process.env, USERPROFILE: join(dir, 'home'), LOCALAPPDATA: local }
}

test('an older install is removed by its own uninstaller, and no data with it', { skip: missing }, async () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-takeover-'))
  const env = homeIn(dir)
  const wentOn = () => {
    rmSync(join(dir, 'went-on'), { force: true })
    const { status } = spawnSync(join(dir, 'setup-CurrentUser.exe'), ['/S'], { env, timeout: 60_000 })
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

test('the app is found open whichever way its folder is spelled, and neither a setup nor an uninstaller is', { skip: missing }, async () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-running-'))
  const short = (path) => spawnSync('cmd', ['/d', '/c', `for %I in ("${path}") do @echo %~sI`], { encoding: 'utf8', windowsVerbatimArguments: true }).stdout.trim()
  const found = (folder) => spawnSync(join(dir, 'Trunkr.exe'), ['/S', `/D=${folder}`], { windowsVerbatimArguments: true, timeout: 60_000 }).status
  let open
  try {
    const app = join(dir, 'a longer name')
    const link = join(dir, 'link')
    mkdirSync(app)
    symlinkSync(app, link, 'junction')
    mkdirSync(join(dir, 'old'))
    compile(dir, 'running', RUNNING(dir))
    assert.equal(found(dir), 0)
    assert.equal(found(app), 0)
    compile(dir, 'open', OPEN(dir))
    copyFileSync(join(dir, 'old', OLDER_EXE), join(app, 'Trunkr.exe'))
    // Windows starts an uninstaller where it is installed, and it goes on from a copy of itself.
    copyFileSync(join(dir, 'old', OLDER_EXE), join(app, 'Uninstall Trunkr.exe'))
    const programs = [app, short(app), link].map((folder) => [join(folder, 'Trunkr.exe'), 1])
    for (const [program, count] of [...programs, [join(app, 'Uninstall Trunkr.exe'), 0]]) {
      open = spawn(program, { stdio: 'ignore' })
      await once(open, 'spawn')
      for (const folder of [app, short(app), link, app.toUpperCase()]) assert.equal(found(folder), count, `${program} from ${folder}`)
      open.kill()
      await once(open, 'exit')
    }
  } finally {
    open?.kill()
    rmSync(dir, { recursive: true, force: true, maxRetries: 10 })
  }
})

test('for all users, nothing that this user\'s programs can write is started or deleted', { skip: missing }, () => {
  const dir = mkdtempSync(join(tmpdir(), 'trunkr-all-users-'))
  const env = homeIn(dir)
  const run = (program, ...args) => spawnSync(join(dir, program), args, { env, timeout: 60_000 }).status
  const entry = (key) => `HKCU\\${UNINSTALL_KEYS}\\${key}`
  const keys = [KEY, `${KEY}-own`]
  try {
    mkdirSync(join(dir, 'old'))
    compile(dir, 'older', OLDER(dir))
    for (const mode of ['all', 'CurrentUser']) {
      compile(dir, `setup-${mode}`, SETUP(dir, mode))
      compile(dir, `part-${mode}`, UNINSTALL_PART(dir, mode))
    }
    // A link where the setups of the updates are kept.
    const precious = join(dir, 'precious')
    const files = ['installer.exe', 'letters', 'letters\\mine.txt', 'mine.txt']
    mkdirSync(join(precious, 'letters'), { recursive: true })
    for (const name of files.filter((name) => name.includes('.'))) writeFileSync(join(precious, name), 'mine')
    const there = () => files.filter((name) => existsSync(join(precious, name)))
    const untouched = () => readFileSync(join(precious, 'installer.exe'), 'utf8') === 'mine'
    symlinkSync(precious, join(env.LOCALAPPDATA, 'trunkr-takeover-test-updater'), 'junction')

    // An uninstaller under each name in this user's registry: started for this user alone, not for all.
    for (const key of keys) {
      reg('add', entry(key), '/v', 'UninstallString', '/d', `"${dir}\\old\\Uninstall Older.exe" /currentuser`, '/f')
      assert.equal(run('setup-all.exe', '/ask'), 2, 'it asks the user to uninstall that one first')
      assert.equal(run('setup-all.exe'), 0)
      assert.ok(existsSync(join(dir, 'went-on')))
      assert.ok(!existsSync(join(dir, 'calls.txt')))
      assert.equal(reg('query', entry(key)).status, 0)
      reg('delete', entry(key), '/f')
      rmSync(join(dir, 'went-on'))
    }
    assert.equal(run('setup-all.exe', '/ask'), 0)
    assert.equal(run('part-all.exe'), 0)
    assert.ok(untouched())
    assert.deepEqual(there(), files)

    // For this user alone, only what the app and its setup keep there goes.
    assert.equal(run('setup-CurrentUser.exe'), 0)
    assert.ok(!untouched())
    assert.equal(run('part-CurrentUser.exe'), 0)
    assert.deepEqual(there(), files.slice(1))
  } finally {
    for (const key of keys) reg('delete', entry(key), '/f')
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
  const mode = (args, PER_USER, PER_MACHINE, ADMIN = '0', UPDATED = '0') => {
    rmSync(join(dir, 'mode'), { force: true })
    const { status } = spawnSync(join(dir, 'mode.exe'), args, { env: { ...process.env, PER_USER, PER_MACHINE, ADMIN, UPDATED }, timeout: 60_000 })
    return existsSync(join(dir, 'mode')) ? readFileSync(join(dir, 'mode'), 'utf8') : status
  }
  try {
    compile(dir, 'mode', MODE(dir, forAll))
    // A silent install elevates by the flag, any other one has the choice made on its page.
    assert.equal(mode(['/S'], '0', '0'), 'CurrentUser 1')
    assert.equal(mode([], '0', '0'), 'all 0')
    // This app is installed already, or the command line said for whom.
    assert.equal(mode(['/S'], '1', '0'), 'CurrentUser 0')
    // No older app for all users.
    compile(dir, 'mode', MODE(dir, `${KEY}-none`))
    assert.equal(mode(['/S'], '0', '0'), 'CurrentUser 0')
    assert.equal(mode([], '0', '0'), 'CurrentUser 0')
    // Installed for this user and for all users too: an update goes into this user's. One for all users
    // alone is updated for all.
    assert.equal(mode(['/S'], '1', '1', '0', '1'), 'CurrentUser 0')
    assert.equal(mode(['/S'], '0', '1', '0', '1'), 'CurrentUser 1')

    // A silent one goes into no folder that holds something else: this user's, or the one for all
    // users once it has the rights for that. The one that only asks for them looks at neither.
    for (const folder of ['for me', 'for all']) mkdirSync(join(dir, folder))
    writeFileSync(join(dir, 'for me', 'mine.txt'), '')
    assert.equal(mode(['/S'], '1', '0'), 2)
    assert.equal(mode([], '1', '0'), 'CurrentUser 0')
    assert.equal(mode(['/S'], '0', '1'), 'CurrentUser 1')
    assert.equal(mode(['/S'], '0', '1', '1'), 'all 1')
    writeFileSync(join(dir, 'for all', 'mine.txt'), '')
    assert.equal(mode(['/S'], '0', '1'), 'CurrentUser 1')
    assert.equal(mode(['/S'], '0', '1', '1'), 2)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
