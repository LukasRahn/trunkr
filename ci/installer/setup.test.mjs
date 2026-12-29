// Whole setups, as electron-builder packs them from electron-builder.yml and build/installer.nsh, with
// a small stand-in for the app: what they do with the folder they install into, with what else lies in
// it and beside it, and with the programs that run there. They have an identity of their own (one with
// the real app's does not compile), install for this user alone, and work in a made-up home.
//
//   npm ci --prefix ci/installer && node --test ci/installer/setup.test.mjs
//
// Windows only, and skipped where nsis.mjs finds no makensis.
import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import {
  copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, parse } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { compile, missing } from './nsis.mjs'

const here = fileURLToPath(new URL('.', import.meta.url))
const NAME = 'TrunkrSetupTest'
const APP_ID = 'dev.trunkr.app.setup-test'
const UNINSTALL = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall'
const SIGN_IN = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce'
const UNINSTALLER = `Uninstall ${NAME}.exe`
const PROGRAMS = [`${NAME}.exe`, 'trunkr-askpass.exe', 'trunkr-holder.exe', 'OpenConsole.exe']
const FILES = ['LICENSE.txt', 'THIRD-PARTY-NOTICES.txt', 'conpty.dll']
const installed = (version) => [...PROGRAMS, ...FILES, `only-${version}.txt`, UNINSTALLER, 'resources', 'resources\\elevate.exe'].sort()

let dir
/// The install folder: what a PowerShell command, a pattern or a comparison by words trips over is in
/// its path.
let app
let env
const running = []

/// The stand-in for every program: it runs for two minutes, or writes down the switch it was given and
/// ends.
const PROGRAM = () => `
Unicode true
Name "program"
OutFile "${dir}\\program.exe"
RequestExecutionLevel user
SilentInstall silent
!include "FileFunc.nsh"
!include "LogicLib.nsh"
Section
  \${GetParameters} $0
  \${If} $0 == ""
    Sleep 120000
  \${Else}
    FileOpen $1 "${dir}\\calls.txt" a
    FileSeek $1 0 END
    FileWrite $1 "$0$\\r$\\n"
    FileClose $1
  \${EndIf}
SectionEnd
`

/// The stand-in for an uninstaller that is not done yet: it says that it runs, and goes on.
const WAITS = () => `
Unicode true
Name "waits"
OutFile "${dir}\\waits.exe"
RequestExecutionLevel user
SilentInstall silent
Section
  FileOpen $1 "${dir}\\waits.txt" w
  FileClose $1
  Sleep 120000
SectionEnd
`

const INCLUDE = () => `
!define OLDER_APP_KEY "${NAME}-older"
!define TEST_FILE "only-\${VERSION}.txt"
!include "${join(here, 'build', 'installer.nsh')}"
!if "\${APP_ID}" != "${APP_ID}"
  !error "this setup has the real app's identity"
!endif
!if "\${OLDER_APP_KEY}" != "${NAME}-older"
  !error "this setup knows the real older app"
!endif
`

const CONFIG = (version) => `
const { readFileSync } = require('node:fs')
const { load } = require(${JSON.stringify(join(here, 'node_modules', 'js-yaml'))})
const real = load(readFileSync(${JSON.stringify(join(here, 'electron-builder.yml'))}, 'utf8'))
module.exports = {
  ...real,
  appId: '${APP_ID}',
  productName: '${NAME}',
  extraMetadata: { name: 'trunkr-setup-test', version: '${version}' },
  compression: 'store',
  directories: { ...real.directories, output: ${JSON.stringify(join(dir, version))} },
  win: { ...real.win, artifactName: 'Trunkr-\${version}-setup.\${ext}' },
  nsis: { ...real.nsis, include: ${JSON.stringify(join(dir, 'installer.nsh'))}, createDesktopShortcut: false, createStartMenuShortcut: false },
}
`

function pack(version) {
  const stage = join(dir, 'stage', version)
  mkdirSync(join(stage, 'resources'), { recursive: true })
  for (const name of PROGRAMS) copyFileSync(join(dir, 'program.exe'), join(stage, name))
  for (const name of [...FILES, `only-${version}.txt`]) writeFileSync(join(stage, name), version)
  const config = join(dir, `${version}.cjs`)
  writeFileSync(config, CONFIG(version))
  const args = ['--win', 'nsis', '--x64', '--prepackaged', stage, '--publish', 'never', '--config', config]
  const done = spawnSync('node', [join(here, 'node_modules', 'electron-builder', 'cli.js'), ...args], { cwd: here, encoding: 'utf8' })
  assert.equal(done.status, 0, (done.stdout + done.stderr).slice(0, 4000))
}

const listed = (folder) => readdirSync(folder, { recursive: true }).sort()
const versionThere = () => readFileSync(join(app, 'conpty.dll'), 'utf8')
/// This version's uninstall entries on the PC.
const entries = () => (spawnSync('reg', ['query', UNINSTALL, '/s', '/f', NAME, '/d'], { encoding: 'utf8' }).stdout.match(/DisplayName/g) ?? []).length

/// Runs a setup or an uninstaller to its end, and answers with its exit code. `/D=` and `_?=` take the
/// rest of the command line as it is, without quotes.
function run(program, args) {
  const done = spawnSync(program, args, { env, windowsVerbatimArguments: true, argv0: `"${program}"`, timeout: 120_000 })
  assert.equal(done.error, undefined, `${program} ${args.join(' ')}`)
  return done.status
}
/// What Windows starts at the next sign-in, null for nothing.
function atSignIn() {
  const read = `[Console]::OutputEncoding = [Text.Encoding]::UTF8; (Get-ItemProperty 'HKCU:${SIGN_IN.slice(4)}').'${NAME} update'`
  return spawnSync('powershell', ['-NoProfile', '-Command', read], { encoding: 'utf8' }).stdout.trim() || null
}
const forgetSignIn = () => spawnSync('reg', ['delete', SIGN_IN, '/v', `${NAME} update`, '/f'])
/// The sign-in: Windows takes the line away, then starts it.
function signIn() {
  const [, program, args] = atSignIn().match(/^"([^"]+)" (.*)$/)
  forgetSignIn()
  run(program, [args])
}
const fileOf = (version) => join(dir, version, `Trunkr-${version}-setup.exe`)
const setup = (version, folder, ...args) => run(fileOf(version), [...args, '/S', `/D=${folder}`])
/// The last version's uninstaller, as a setup starts it.
const OLD = ['/S', '/KEEP_APP_DATA', '/currentuser', '--updated']

/// As Windows' settings do. The uninstaller goes on from a copy of itself.
async function uninstall(...args) {
  assert.equal(run(join(app, UNINSTALLER), ['/currentuser', '/S', ...args]), 0)
  for (let i = 0; i < 120 && (entries() || existsSync(join(app, UNINSTALLER))); i++) await sleep(250)
  assert.equal(entries(), 0)
}

/// One of the stand-ins, open.
async function open(program) {
  mkdirSync(dirname(program), { recursive: true })
  if (!existsSync(program)) copyFileSync(join(dir, 'program.exe'), program)
  const child = spawn(program, [], { stdio: 'ignore' })
  await once(child, 'spawn')
  running.push(child)
  return child
}
const runs = (child) => child.exitCode === null && child.signalCode === null
/// Which of them still run, once Node has heard of those that ended.
const stillRun = async (children) => (await sleep(300), children.map(runs))

const clean = () => rmSync(app, { recursive: true, force: true })

before(() => {
  if (missing) return
  assert.ok(existsSync(join(here, 'node_modules')), 'first: npm ci --prefix ci/installer')
  assert.equal(entries(), 0, `an earlier run left ${NAME} installed`)
  dir = mkdtempSync(join(tmpdir(), 'trunkr-setup-'))
  app = join(dir, "it's [1] grüße ‘ß’ $x", NAME)
  const home = join(dir, 'home')
  const local = join(home, 'AppData', 'Local')
  mkdirSync(join(local, 'Temp'), { recursive: true })
  mkdirSync(join(home, 'AppData', 'Roaming'), { recursive: true })
  env = {
    ...process.env, USERPROFILE: home, LOCALAPPDATA: local, APPDATA: join(home, 'AppData', 'Roaming'), TEMP: join(local, 'Temp'), TMP: join(local, 'Temp'),
  }
  compile(dir, 'program', PROGRAM())
  compile(dir, 'waits', WAITS())
  writeFileSync(join(dir, 'installer.nsh'), INCLUDE())
  for (const version of ['0.0.1', '0.0.2']) pack(version)
})

after(async () => {
  if (!dir) return
  for (const child of running.filter(runs)) {
    child.kill()
    await once(child, 'exit')
  }
  forgetSignIn()
  if (entries()) {
    // The uninstaller first, for what it alone knows.
    if (existsSync(join(app, UNINSTALLER))) await uninstall()
  }
  rmSync(dir, { recursive: true, force: true, maxRetries: 10 })
})

test('a setup goes into no folder that holds something else', { skip: missing }, async () => {
  const updater = join(env.LOCALAPPDATA, 'trunkr-setup-test-updater')
  const refused = (what) => {
    const there = listed(app)
    assert.equal(setup('0.0.1', app), 2, what)
    assert.deepEqual(listed(app), there, what)
    assert.equal(entries(), 0, what)
    rmSync(app, { recursive: true })
  }
  mkdirSync(join(app, '.git'), { recursive: true })
  refused('a folder in it')
  mkdirSync(app)
  for (const name of ['LICENSE.txt', 'main.rs']) writeFileSync(join(app, name), 'mine')
  refused('one of two files is not the app\'s')
  mkdirSync(join(app, 'resources'), { recursive: true })
  writeFileSync(join(app, 'resources', 'picture.png'), 'mine')
  refused('a file in a folder of a name the app has too')
  assert.ok(!existsSync(updater))

  // A folder that is empty, and one that is not there.
  mkdirSync(app)
  for (const what of ['empty', 'not there']) {
    assert.equal(setup('0.0.1', app), 0, what)
    assert.deepEqual(listed(app), installed('0.0.1'), what)
    assert.equal(entries(), 1)
    assert.deepEqual(listed(updater), ['installer.exe'])
    await uninstall()
    assert.ok(!existsSync(app), what)
    assert.ok(!existsSync(updater), 'a setup is left behind')
  }

  // What an uninstall could not delete, or an install that was cut short left.
  mkdirSync(join(app, 'resources'), { recursive: true })
  for (const name of ['openconsole.exe', 'conpty.dll', 'resources\\elevate.exe']) writeFileSync(join(app, name), 'old')
  assert.equal(setup('0.0.1', app), 0)
  assert.equal(versionThere(), '0.0.1')

  // An update does not move into another folder that holds something else.
  const other = join(dir, 'trunkr projects')
  mkdirSync(other)
  writeFileSync(join(other, 'mine.txt'), 'mine')
  const there = listed(app)
  assert.equal(setup('0.0.2', other), 2)
  assert.deepEqual(listed(other), ['mine.txt'])
  assert.deepEqual(listed(app), there)
  // It does go into its own one where the uninstaller is gone (a virus scanner takes such programs),
  // and what the user put there stays.
  rmSync(join(app, UNINSTALLER))
  writeFileSync(join(app, 'notes.txt'), 'mine')
  assert.equal(setup('0.0.2', app), 0)
  assert.equal(versionThere(), '0.0.2')
  assert.equal(entries(), 1)
  assert.equal(readFileSync(join(app, 'notes.txt'), 'utf8'), 'mine')
  await uninstall()
  assert.deepEqual(listed(app), ['notes.txt', 'only-0.0.1.txt'])
})

test('an update and an uninstall take the app\'s files and programs, and nothing of the user\'s', { skip: missing }, async () => {
  clean()
  assert.equal(setup('0.0.1', app), 0)
  // The user's own, put there later: a project in the folder, with a program of it open.
  const mine = join(app, 'projects', 'mine.exe')
  const own = ['notes.txt', 'projects', 'projects\\mine.exe', 'resources', 'resources\\picture.png']
  for (const name of ['notes.txt', 'resources\\picture.png']) writeFileSync(join(app, name), 'mine')
  const others = [await open(mine)]
  // Beside it, one whose name starts the same, and one that reads the same by words.
  for (const folder of [`${app} beside`, app.replaceAll('ß', 'ss')]) others.push(await open(join(folder, `${NAME}.exe`)))
  const ours = [await open(join(app, `${NAME}.exe`)), await open(join(app, 'trunkr-askpass.exe'))]

  // The setup itself lies in the folder too.
  const there = join(app, 'Trunkr-0.0.2-setup.exe')
  copyFileSync(fileOf('0.0.2'), there)
  assert.equal(run(there, ['/S', `/D=${app}`]), 0)
  assert.equal(versionThere(), '0.0.2')
  assert.deepEqual(listed(app), [...new Set([...installed('0.0.2'), ...own, 'Trunkr-0.0.2-setup.exe'])].sort())
  assert.deepEqual(await stillRun(others), [true, true, true])
  assert.deepEqual(await stillRun(ours), [false, false])
  assert.equal(entries(), 1)

  const again = await open(join(app, `${NAME}.exe`))
  await uninstall()
  assert.deepEqual(listed(app), [...own, 'Trunkr-0.0.2-setup.exe'].sort())
  assert.deepEqual(await stillRun([again]), [false])
  assert.deepEqual(await stillRun(others), [true, true, true])
  assert.deepEqual(readFileSync(join(dir, 'calls.txt'), 'utf8').trim().split('\r\n').at(-1), '--end-kept-terminals')
  assert.equal(setup('0.0.2', app), 2, 'the user\'s files are in it now')
  for (const child of others) {
    child.kill()
    await once(child, 'exit')
  }
  rmSync(app, { recursive: true })
})

test('an uninstaller started in place, and a file in use', { skip: missing }, async () => {
  clean()
  assert.equal(setup('0.0.1', app), 0)
  // A program that has a file open and shares it with nobody.
  const locks = spawn('powershell', ['-NoProfile', '-Command', "$f = [IO.File]::Open($env:LOCKED, 'Open', 'Read', 'None'); 'open'; Start-Sleep 60"], {
    env: { ...process.env, LOCKED: join(app, 'resources', 'elevate.exe') }, stdio: ['ignore', 'pipe', 'inherit'],
  })
  running.push(locks)
  await once(locks.stdout, 'data')
  assert.notEqual(run(join(app, UNINSTALLER), [...OLD, `_?=${app}`]), 0)
  assert.deepEqual(listed(app), installed('0.0.1'), 'all of it is there again')
  assert.equal(entries(), 1)
  locks.kill()
  await once(locks, 'exit')

  // Where a policy forbids programs in the temporary folder, a setup starts it so.
  assert.equal(run(join(app, UNINSTALLER), [...OLD, `_?=${app}`]), 0)
  assert.deepEqual(listed(app), [UNINSTALLER], 'but itself, which runs')
  assert.equal(entries(), 0)
  assert.equal(setup('0.0.2', app), 0)
  assert.deepEqual(listed(app), installed('0.0.2'))
  await uninstall()
  assert.ok(!existsSync(app))
})

test('an install folder that is a link to another one', { skip: missing }, async () => {
  clean()
  const real = join(dir, 'moved')
  mkdirSync(real)
  symlinkSync(real, app, 'junction')
  try {
    assert.equal(setup('0.0.1', app), 0)
    writeFileSync(join(real, 'notes.txt'), 'mine')
    let ours = await open(join(app, `${NAME}.exe`))
    assert.equal(setup('0.0.2', app), 0)
    assert.deepEqual(await stillRun([ours]), [false])
    assert.deepEqual(listed(real), [...installed('0.0.2'), 'notes.txt'].sort())
    ours = await open(join(app, `${NAME}.exe`))
    await uninstall()
    assert.deepEqual(await stillRun([ours]), [false])
    assert.deepEqual(listed(real), ['notes.txt'])
    assert.ok(lstatSync(app).isSymbolicLink(), 'the link is gone')
  } finally {
    rmSync(app, { recursive: true, force: true })
  }
})

// Windows shuts down, or the power goes, while the last version's files are away and the new ones are not
// there yet.
test('an update that is cut short is finished at the next sign-in', { skip: missing }, async () => {
  clean()
  assert.equal(setup('0.0.1', app), 0)
  assert.equal(atSignIn(), null, 'an install by hand has nothing to finish')

  const uninstaller = join(app, UNINSTALLER)
  renameSync(uninstaller, join(dir, 'uninstaller.exe'))
  copyFileSync(join(dir, 'waits.exe'), uninstaller)
  const update = spawn(fileOf('0.0.2'), ['--updated', '/S', `/D=${app}`], { env, windowsVerbatimArguments: true, stdio: 'ignore' })
  running.push(update)
  for (let i = 0; i < 240 && !existsSync(join(dir, 'waits.txt')); i++) await sleep(250)
  spawnSync('taskkill', ['/PID', String(update.pid), '/T', '/F'])
  if (runs(update)) await once(update, 'exit')
  copyFileSync(join(dir, 'uninstaller.exe'), uninstaller)
  assert.ok(existsSync(join(dir, 'waits.txt')), 'the last version\'s uninstaller did not start')
  const line = atSignIn()
  assert.ok(line?.endsWith(` /D=${app}`), String(line))
  assert.ok(line.length <= 260, 'Windows starts no longer one')

  // Cut short before anything of it went, the app is whole, and may be open.
  signIn()
  assert.equal(versionThere(), '0.0.1')
  assert.equal(atSignIn(), null)

  // As that uninstaller leaves it: the program is the first to go, the entry the last.
  const add = spawnSync('reg', ['add', SIGN_IN, '/v', `${NAME} update`, '/d', line, '/f'], { encoding: 'utf8' })
  assert.equal(add.status, 0, add.stderr)
  assert.equal(atSignIn(), line)
  for (const name of installed('0.0.1').filter((name) => name !== 'conpty.dll' && name !== 'resources')) rmSync(join(app, name))
  const found = spawnSync('reg', ['query', UNINSTALL, '/s', '/f', NAME, '/d'], { encoding: 'utf8' }).stdout.match(/^HKEY_CURRENT_USER.*$/m)
  assert.equal(spawnSync('reg', ['delete', found[0].trim(), '/f']).status, 0)
  assert.equal(entries(), 0)
  // What the user has in the folder stays there, and does not keep the app away.
  const notes = join(app, 'notes.txt')
  writeFileSync(notes, 'mine')
  signIn()
  assert.deepEqual(listed(app), [...installed('0.0.2'), 'notes.txt'].sort())
  assert.equal(readFileSync(notes, 'utf8'), 'mine')
  assert.equal(versionThere(), '0.0.2')
  assert.equal(entries(), 1)
  assert.equal(atSignIn(), null)
  rmSync(notes)

  // One that comes to its end leaves nothing to finish.
  assert.equal(setup('0.0.2', app, '--updated'), 0)
  assert.equal(atSignIn(), null)
  await uninstall()
})

// Moved to another drive, a file is copied, and Windows calls that done where a program still runs from
// the first one.
const away = join(here, '..', '..', 'target')
const twoDrives = parse(away).root.toLowerCase() !== parse(tmpdir()).root.toLowerCase()
test('a file in use on another drive than the temporary folder\'s', { skip: missing || !twoDrives }, async () => {
  mkdirSync(away, { recursive: true })
  const home = app
  const folder = mkdtempSync(join(away, 'trunkr-setup-'))
  app = join(folder, NAME)
  let uses
  try {
    assert.equal(setup('0.0.1', app), 0)
    const library = join(app, 'conpty.dll')
    copyFileSync(join(process.env.SystemRoot, 'System32', 'version.dll'), library)
    const load = "$k = Add-Type -PassThru -Namespace T -Name K -MemberDefinition '[DllImport(\"kernel32.dll\", CharSet = CharSet.Unicode)] public static extern IntPtr LoadLibraryW(string file);'; if ($k::LoadLibraryW($env:LOADED) -ne 0) { 'open' }; Start-Sleep 60"
    uses = spawn('powershell', ['-NoProfile', '-Command', load], { env: { ...process.env, LOADED: library }, stdio: ['ignore', 'pipe', 'inherit'] })
    assert.match(String((await once(uses.stdout, 'data'))[0]), /open/)
    assert.notEqual(run(join(app, UNINSTALLER), [...OLD, `_?=${app}`]), 0)
    assert.deepEqual(listed(app), installed('0.0.1'), 'all of it is there again')
    uses.kill()
    await once(uses, 'exit')
    assert.equal(run(join(app, UNINSTALLER), [...OLD, `_?=${app}`]), 0)
    assert.deepEqual(listed(app), [UNINSTALLER])
  } finally {
    uses?.kill()
    app = home
    rmSync(folder, { recursive: true, force: true, maxRetries: 10 })
  }
})
