// An installed Trunkr updates itself to the next version, end to end: two builds packed as real
// setups, a signed feed on this PC, and the app's own window played by a script. README.md says what
// it proves and what not. Windows only.
//
//   npm ci --prefix ci/installer
//   node ci/installer/update-test/run.mjs            build both setups, then play
//   node ci/installer/update-test/run.mjs build|play  only the one half
//
// It is safe beside an installed Trunkr: the setups have an identity of their own (installer.nsh,
// electron-builder.cjs), no setup starts before `proven` has read that in it, and the app works in a
// made-up home. Everything it makes is in target/update-test.
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { createHash, generateKeyPairSync } from 'node:crypto'
import { once } from 'node:events'
import {
  closeSync, copyFileSync, cpSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, renameSync, rmSync,
  statSync, utimesSync, writeFileSync, writeSync,
} from 'node:fs'
import { createServer } from 'node:net'
import { dirname, join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { stored } from '../../names.mjs'

const here = dirname(fileURLToPath(import.meta.url))
const installer = join(here, '..')
const root = join(here, '..', '..', '..')
const work = join(root, 'target', 'update-test')
const dist = join(work, 'dist')
const program = join(work, 'app')
const exe = join(program, 'TrunkrE2E.exe')
const home = join(work, 'home')
const local = join(home, 'AppData', 'Local')
const data = join(home, 'AppData', 'Roaming', stored('DATA_DIR'))
const pending = join(local, stored('UPDATER_DIR'), 'pending')
const setupOf = (version) => `Trunkr-${version}-setup.exe`

/// electron-builder's name for an app's entries in the registry, from its appId (NsisTarget.js).
function guid(appId) {
  const space = Buffer.from('50e065bc313411e69bab38c9862bdaf3', 'hex')
  const h = createHash('sha1').update(space).update(appId).digest().subarray(0, 16)
  h[6] = (h[6] & 0x0f) | 0x50
  h[8] = (h[8] & 0x3f) | 0x80
  return h.toString('hex').replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, '$1-$2-$3-$4-$5')
}
const OWN = guid('dev.trunkr.app.e2e')
const REAL = guid('dev.trunkr.app')
const OLDER = /!define OLDER_APP_KEY "([^"]+)"/.exec(readFileSync(join(installer, 'build', 'installer.nsh'), 'utf8'))[1]
const UNINSTALL = 'Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall'
/// What Windows starts at the next sign-in, should an update be cut short.
const FINISH = ['HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce', '/v', 'TrunkrE2E update']

const say = (line) => console.log(`${new Date().toTimeString().slice(0, 8)} ${line}`)

function run(program, args, options = {}) {
  const done = spawnSync(program, args, { stdio: 'inherit', ...options })
  assert.equal(done.status, 0, `${program} ${args.join(' ')}: ${done.error ?? done.stderr ?? done.status}`)
  return done.stdout
}

function powershell(script) {
  const utf8 = '[Console]::OutputEncoding = [Text.Encoding]::UTF8; '
  return run('powershell', ['-NoProfile', '-NonInteractive', '-Command', utf8 + script], {
    encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1 << 26,
  })
}

const versionOf = (file) => powershell(`(Get-Item -LiteralPath '${file}').VersionInfo.ProductVersion`).trim()

// ---------------------------------------------------------------- build

/// A debug build of `version`, as only that takes a feed and a key of a test, packed as the release
/// workflow packs one.
function pack(version) {
  const toml = join(root, 'crates', 'app', 'Cargo.toml')
  const lock = join(root, 'Cargo.lock')
  const before = [toml, lock].map((file) => [file, readFileSync(file, 'utf8')])
  const stage = join(work, 'stage', version)
  mkdirSync(join(stage, 'resources'), { recursive: true })
  try {
    const [own, locked] = before.map(([, text]) => text)
    writeFileSync(toml, own.replace(/^version = "[^"]*"/m, `version = "${version}"`))
    writeFileSync(lock, locked.replace(/^(name = "trunkr"\r?\nversion = ")[^"]*/m, `$1${version}`))
    // cargo keeps each version's fingerprint but one trunkr.exe for all of them: seen as new, it links again.
    utimesSync(join(root, 'crates', 'app', 'src', 'main.rs'), new Date(), new Date())
    run('cargo', ['build', '--workspace', '--locked'], { cwd: root })
  } finally {
    for (const [file, text] of before) writeFileSync(file, text)
  }
  const built = join(root, 'target', 'debug')
  assert.equal(versionOf(join(built, 'trunkr.exe')), version)
  copyFileSync(join(built, 'trunkr.exe'), join(stage, 'TrunkrE2E.exe'))
  for (const name of ['trunkr-askpass.exe', 'trunkr-holder.exe']) copyFileSync(join(built, name), join(stage, name))
  run('node', [join(root, 'scripts', 'conpty.mjs'), '--arch', 'x64', stage])
  copyFileSync(join(root, 'LICENSE'), join(stage, 'LICENSE.txt'))
  copyFileSync(join(root, 'THIRD-PARTY-NOTICES.txt'), join(stage, 'THIRD-PARTY-NOTICES.txt'))
  // An update leaves nothing of the version before.
  writeFileSync(join(stage, `only-${version}.txt`), version)

  const out = join(dist, version)
  const builder = join(installer, 'node_modules', 'electron-builder', 'cli.js')
  const args = ['--win', 'nsis', '--x64', '--prepackaged', stage, '--publish', 'never', '--config', join(here, 'electron-builder.cjs')]
  run('node', [builder, ...args], { cwd: installer, env: { ...process.env, UPDATE_TEST_VERSION: version, UPDATE_TEST_DIST: out } })
  proven(join(out, setupOf(version)))
}

/// Refuses a setup that could touch an installed app. It is packed without compression, so the entries
/// it knows can be read in it: its own and the made-up older app's, and neither real one's.
function proven(setup) {
  const bytes = readFileSync(setup)
  const names = (text) => [text, text.toUpperCase()].some((t) => bytes.includes(Buffer.from(t, 'utf16le')))
  for (const key of [OWN, 'trunkr-e2e-older', 'trunkr-e2e-updater']) assert.ok(names(key), `${setup} does not name ${key}: not started`)
  for (const key of [REAL, OLDER]) assert.ok(!names(key), `${setup} names ${key}, a real app's entry: not started`)
}

function build() {
  assert.ok(existsSync(join(installer, 'node_modules')), 'first: npm ci --prefix ci/installer')
  rmSync(work, { recursive: true, force: true })
  for (const version of ['0.0.1', '0.0.2']) {
    say(`build and pack ${version}`)
    pack(version)
  }
}

// ---------------------------------------------------------------- the feed

function keyPair() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519')
  return { pub: publicKey.export({ type: 'spki', format: 'pem' }), priv: privateKey.export({ type: 'pkcs8', format: 'pem' }) }
}

/// The feed offers `version`, signed with `key`. With `tampered`, one byte of its setup is another one
/// afterwards. A version that was not built is 0.0.2's setup under that name: it is never installed.
function offer(version, key, { tampered = false } = {}) {
  const from = existsSync(join(dist, version)) ? version : '0.0.2'
  const signed = join(work, 'signed')
  rmSync(signed, { recursive: true, force: true })
  mkdirSync(signed)
  copyFileSync(join(dist, from, setupOf(from)), join(signed, setupOf(version)))
  const yml = join(signed, 'latest.yml')
  writeFileSync(yml, readFileSync(join(dist, from, 'latest.yml'), 'utf8').replaceAll(from, version))
  run('node', [join(installer, 'sign-release.mjs'), yml], {
    env: { ...process.env, UPDATE_SIGNING_KEY: key.priv, UPDATE_TEST_PUBKEY: key.pub }, stdio: ['ignore', 'ignore', 'inherit'],
  })
  if (tampered) alter(join(signed, setupOf(version)))
  const releases = join(work, 'feed', 'releases')
  mkdirSync(join(releases, 'latest', 'download'), { recursive: true })
  const files = join(releases, 'download', `v${version}`)
  mkdirSync(files, { recursive: true })
  copyFileSync(join(signed, setupOf(version)), join(files, setupOf(version)))
  // Moved, so no look ever reads half of it.
  renameSync(yml, join(releases, 'latest', 'download', 'latest.yml'))
}

/// One byte in the middle of `file` changes, its size does not.
function alter(file) {
  const middle = Math.floor(statSync(file).size / 2)
  const byte = readFileSync(file)[middle]
  const open = openSync(file, 'r+')
  writeSync(open, Buffer.from([byte ^ 0xff]), 0, 1, middle)
  closeSync(open)
}

async function freePort() {
  const server = createServer().listen(0, '127.0.0.1')
  await once(server, 'listening')
  const { port } = server.address()
  server.close()
  return port
}

// ---------------------------------------------------------------- play

const reg = (...args) => spawnSync('reg', args, { encoding: 'utf8' })

/// The uninstall entries of the apps this PC may really have, with every file of their folders.
/// Read only.
function installedApps() {
  const seen = []
  for (const hive of ['HKCU', 'HKLM']) {
    for (const key of [REAL, OLDER]) {
      const entry = reg('query', `${hive}\\${UNINSTALL}\\${key}`, '/reg:64')
      if (entry.status !== 0) continue
      const place = reg('query', `${hive}\\Software\\${key}`, '/v', 'InstallLocation', '/reg:64').stdout ?? ''
      const folder = /REG_SZ\s+(.+?)\r?\n/.exec(place)?.[1]
      const files = folder && existsSync(folder) ? readdirSync(folder, { recursive: true }).sort() : []
      const facts = files.map((name) => ({ name, at: statSync(join(folder, name)) }))
      seen.push(entry.stdout, ...facts.map(({ name, at }) => `${name} ${at.size} ${at.mtimeMs}`))
    }
  }
  return seen
}

/// The programs that run now, with a path.
function programs() {
  const list = powershell('ConvertTo-Json -Compress @(Get-CimInstance Win32_Process | Where-Object ExecutablePath | Select-Object ProcessId, ParentProcessId, ExecutablePath, CommandLine)')
  return JSON.parse(list).map((p) => ({ pid: p.ProcessId, parent: p.ParentProcessId, path: p.ExecutablePath, line: p.CommandLine ?? '' }))
}
const below = (folder) => (p) => p.path.toLowerCase().startsWith(`${folder}\\`.toLowerCase())

/// Waits until `what` gives something, `seconds` at most.
async function until(name, seconds, what) {
  for (const end = Date.now() + seconds * 1000; ; await sleep(500)) {
    const found = what()
    if (found) return found
    if (Date.now() < end) continue
    const left = programs().filter(below(work)).map((p) => `\n  ${p.pid} ${p.line}`)
    assert.fail(`not within ${seconds} s: ${name}. What runs from ${work}:${left.join('') || ' nothing'}`)
  }
}

// What a kept terminal runs here. Its size is no other ping's on this PC.
const PING = 'ping -t -l 47 127.0.0.1'
const pings = () => programs().filter((p) => /\\ping\.exe$/i.test(p.path) && p.line.includes('-l 47 127.0.0.1'))
const updatesLog = () => (existsSync(join(data, 'updates.log')) ? readFileSync(join(data, 'updates.log'), 'utf8') : '')

/// Only what Windows and its programs need, and the made-up home for all else: nothing of this shell
/// reaches the app, its terminals or the setups.
function environment(port, key) {
  const windows = /^(SystemRoot|SystemDrive|windir|ComSpec|PATHEXT|OS|NUMBER_OF_PROCESSORS|PROCESSOR_\w+|USERNAME|USERDOMAIN|COMPUTERNAME|PUBLIC|ProgramData|ALLUSERSPROFILE|(Common)?Program(Files|W6432)(\(x86\))?)$/i
  const kept = Object.entries(process.env).filter(([name]) => windows.test(name))
  const system = join(process.env.SystemRoot, 'System32')
  return {
    ...Object.fromEntries(kept),
    PATH: [system, process.env.SystemRoot, join(system, 'WindowsPowerShell', 'v1.0')].join(';'),
    USERPROFILE: home, HOME: home, TEMP: join(work, 'tmp'), TMP: join(work, 'tmp'),
    APPDATA: join(home, 'AppData', 'Roaming'), LOCALAPPDATA: local,
    TRUNKR_TEST_HOME: home, TRUNKR_DISCORD_OFF: '1', RUST_LOG: 'info',
    // Nothing reaches the internet.
    TRUNKR_API_URL: 'http://127.0.0.1:9', HTTP_PROXY: 'http://127.0.0.1:9', HTTPS_PROXY: 'http://127.0.0.1:9', NO_PROXY: '127.0.0.1',
    TRUNKR_UPDATE_URL: `http://127.0.0.1:${port}/releases`,
    TRUNKR_UPDATE_PUBKEY: Buffer.from(key.pub).toString('base64'),
  }
}

// What the window's × does. The pause is only there as a script that is through ends the app at once.
const QUIT = ['action mac_menu::Quit', 'pause 120s']
const HELP = ['action workspace::OpenSettings', 'click "Updates & help"']

/// The installed app, played by a script of `steps`: resolves once it has ended.
async function app(env, name, steps) {
  const out = join(work, 'out', name)
  mkdirSync(out, { recursive: true })
  writeFileSync(join(out, 'steps.txt'), steps.join('\n') + '\n')
  const log = openSync(join(out, 'app.log'), 'w')
  const args = ['--own-session', '--window-size', '1200x800', '--script', join(out, 'steps.txt'), '--script-out', out]
  const child = spawn(exe, args, { env, cwd: home, stdio: ['ignore', log, log] })
  const [code] = await once(child, 'exit')
  closeSync(log)
  const said = readFileSync(join(out, 'script.txt'), 'utf8').trim().split('\n')
  const failed = said.find((line) => !line.startsWith('ok'))
  assert.ok(!failed, `${name}: ${failed} (${out})`)
  // Up to the quit, which is the last step to answer.
  const quits = steps.includes(QUIT[0])
  assert.equal(said.length, quits ? steps.length - 1 : steps.length + 1, `${name}: ended with ${code} after "${said.at(-1)}" (${out})`)
  say(`  played: ${name}`)
}

const MARK = 'here'
/// Everything the user has: the marker files, and the setting and the project of the config.
function dataIsThere() {
  for (const file of [join(data, 'marker.txt'), join(home, stored('HOME_DIR'), 'marker.txt')]) {
    assert.equal(readFileSync(file, 'utf8'), MARK)
  }
  const config = JSON.parse(readFileSync(join(data, stored('CONFIG_FILE')), 'utf8'))
  assert.equal(config.settings.titleBarCat, false)
  assert.equal(config.workspaces[0].name, 'Notes')
}

function installedIs(version) {
  // Windows takes a program's folders from USERPROFILE, so the setup keeps its copy in the made-up home.
  assert.ok(existsSync(join(local, 'trunkr-e2e-updater', 'installer.exe')))
  assert.equal(versionOf(exe), version)
  const files = readdirSync(program, { recursive: true }).filter((f) => !/^(uninstallerIcon\.ico|resources.*|Uninstall .*)$/.test(f))
  const packed = readdirSync(join(work, 'stage', version), { recursive: true }).filter((f) => !f.startsWith('resources'))
  assert.deepEqual(files.sort(), packed.sort())
  const entry = reg('query', `HKCU\\${UNINSTALL}\\${OWN}`, '/v', 'DisplayVersion').stdout
  assert.match(entry, new RegExp(`DisplayVersion\\s+REG_SZ\\s+${version.replaceAll('.', '\\.')}\\s`))
  const names = reg('query', `HKCU\\${UNINSTALL}`, '/s', '/v', 'DisplayName').stdout
  assert.equal(names.match(/TrunkrE2E/g).length, 1, 'more than one uninstall entry')
  assert.notEqual(reg('query', ...FINISH).status, 0, 'an update that is through would start again at the next sign-in')
}

async function play() {
  for (const version of ['0.0.1', '0.0.2']) proven(join(dist, version, setupOf(version)))
  assert.notEqual(reg('query', `HKCU\\${UNINSTALL}\\${OWN}`).status, 0, 'an earlier run is still installed: uninstall TrunkrE2E first')
  const apps = installedApps()
  say(`apps installed on this PC, only read: ${apps.filter((line) => line.includes('DisplayName')).length}`)
  for (const name of ['app', 'home', 'tmp', 'out', 'feed', 'signed']) rmSync(join(work, name), { recursive: true, force: true })
  for (const dir of [data, join(home, stored('HOME_DIR')), join(home, 'notes'), join(work, 'tmp'), join(work, 'feed')]) mkdirSync(dir, { recursive: true })
  writeFileSync(join(data, stored('CONFIG_FILE')), JSON.stringify({
    settings: { sounds: false, discordPresence: false, titleBarCat: false },
    workspaces: [{ id: 'notes', name: 'Notes', rootCwd: join(home, 'notes'), shell: 'cmd' }],
  }))
  for (const dir of [data, join(home, stored('HOME_DIR')), join(home, 'notes')]) writeFileSync(join(dir, 'marker.txt'), MARK)

  const [ours, stranger] = [keyPair(), keyPair()]
  const port = await freePort()
  const env = environment(port, ours)
  const server = spawn('node', [join(installer, 'serve-feed.mjs'), join(work, 'feed'), String(port)], { stdio: 'ignore' })
  const setup = (version) => run(join(dist, version, setupOf(version)), ['/S', `/D=${program}`], { env, windowsVerbatimArguments: true, timeout: 300_000 })
  /// The uninstaller goes on from a copy of itself, so its end is that of what it takes away.
  const uninstall = async (...args) => {
    run(join(program, 'Uninstall TrunkrE2E.exe'), ['/S', ...args], { env })
    await until('the uninstall is through', 120, () => reg('query', `HKCU\\${UNINSTALL}\\${OWN}`).status !== 0 && !existsSync(program))
    assert.ok(!existsSync(join(local, 'trunkr-e2e-updater')), 'a setup is left behind')
    await until('the uninstaller has ended', 60, () => !programs().some(below(join(work, 'tmp'))))
  }
  /// The one ping, the same as before.
  let ping
  const pingRunsOn = () => {
    const now = pings()
    assert.equal(now.length, 1, `${now.length} pings`)
    ping ??= now[0].pid
    assert.equal(now[0].pid, ping, 'the ping in the kept terminal is another one')
  }

  try {
    say('0.0.1 is installed; an update signed with another key is refused')
    setup('0.0.1')
    installedIs('0.0.1')
    offer('0.0.2', stranger)
    await app(env, '1-signature', [
      'wait "Notes" 60s', 'click "Notes"', 'wait "New agent" 10s', 'click "Terminal"', 'gone "New agent" 10s', 'wait "notes>" 20s',
      `type "${PING}"`, 'keys enter', 'wait "TTL=" 10s',
      ...HELP, 'wait "Last check failed, will retry" 30s', 'picture refused', ...QUIT,
    ])
    assert.match(updatesLog(), /no offer: /)
    assert.ok(!existsSync(join(pending, setupOf('0.0.2'))), 'a setup nobody signed for was downloaded')
    installedIs('0.0.1')
    pingRunsOn()

    say('a setup with one other byte is refused, the right one goes in at the quit')
    offer('0.0.2', ours, { tampered: true })
    const played = app(env, '2-update', [
      'wait "TTL=" 60s', ...HELP, 'wait "Last check failed, will retry" 60s', 'picture refused',
      // The driver mends the feed meanwhile.
      'pause 10s', 'click "Check now"', 'wait "Update 0.0.2 is ready" 60s', 'picture ready',
      // The message, the pill's card instead, and the question, up to the last click: "Restart & update"
      // starts the app through Explorer, on the real home.
      'keys escape', 'wait "New update available"', 'picture told', 'click "New update available"',
      'wait "Update 0.0.2 is ready"', 'gone "New update available"', 'picture card',
      'click "Restart & update"', 'wait "Restart & update?"', 'picture asked', 'click "Later"', ...QUIT,
    ])
    const mended = until('the tampered setup is refused', 120, () => /check failed: Verify/.test(updatesLog())).then(() => {
      assert.ok(!existsSync(join(pending, setupOf('0.0.2'))), 'the tampered setup was kept')
      offer('0.0.2', ours)
    })
    await Promise.all([played, mended])
    assert.match(updatesLog(), /installer started \(relaunch: false\)/)
    await until('the setup has ended', 180, () => !programs().some(below(pending)))
    installedIs('0.0.2')
    dataIsThere()
    pingRunsOn()

    say('0.0.2 has the terminal again; a setup altered on this PC is not started')
    offer('0.0.3', ours)
    const again = app(env, '3-attached', [
      'wait "TTL=" 60s', 'picture attached', ...HELP, 'wait "Update 0.0.3 is ready" 60s', 'pause 10s', ...QUIT,
    ])
    const staged = join(pending, setupOf('0.0.3'))
    const altered = until('0.0.3 is staged', 120, () => existsSync(staged)).then(async () => {
      await sleep(3000)
      alter(staged)
    })
    await Promise.all([again, altered])
    assert.match(updatesLog(), /install refused: the staged installer does not match its signature/)
    assert.ok(!programs().some(below(pending)), 'the altered setup was started')
    installedIs('0.0.2')
    pingRunsOn()

    say('an uninstall while the app is open: the app and its terminals end, the data stays')
    offer('0.0.2', ours)
    const open = spawn(exe, ['--own-session'], { env, cwd: home, stdio: 'ignore' })
    const ended = once(open, 'exit')
    await until('the app has its lock', 60, () => programs().some((p) => p.pid === open.pid))
    await sleep(8000)
    await uninstall()
    await ended
    dataIsThere()
    await until('the kept terminal has ended', 30, () => pings().length === 0 && !programs().some(below(data)))

    say('installed again, everything is there; an uninstall that deletes the data')
    ping = undefined
    setup('0.0.2')
    installedIs('0.0.2')
    await app(env, '4-again', [
      // The terminal of before, started anew.
      'wait "notes>" 60s', 'wait "Command Prompt"', 'picture again', `type "${PING}"`, 'keys enter', 'wait "TTL=" 10s',
      ...HELP, 'wait "Up to date" 30s', ...QUIT,
    ])
    pingRunsOn()
    dataIsThere()
    await uninstall('--delete-user-data')
    for (const dir of [data, dirname(pending), join(home, stored('HOME_DIR'))]) assert.ok(!existsSync(dir), `${dir} is still there`)
    assert.equal(pings().length, 0)
    assert.equal(readFileSync(join(home, 'notes', 'marker.txt'), 'utf8'), MARK, "the user's own folder was touched")
  } finally {
    server.kill()
    for (const p of programs().filter(below(work))) spawnSync('taskkill', ['/F', '/PID', String(p.pid)], { stdio: 'ignore' })
    for (const p of pings()) spawnSync('taskkill', ['/F', '/PID', String(p.pid)], { stdio: 'ignore' })
    for (const key of [`HKCU\\${UNINSTALL}\\${OWN}`, `HKCU\\Software\\${OWN}`]) reg('delete', key, '/f')
    reg('delete', ...FINISH, '/f')
    assert.deepEqual(installedApps(), apps, 'an app that is installed on this PC has changed')
    say('the apps installed on this PC are as they were')
  }
}

assert.equal(process.platform, 'win32', 'Windows only')
const half = process.argv[2]
assert.ok([undefined, 'build', 'play'].includes(half), 'run.mjs [build|play]')
if (half !== 'play') build()
if (half !== 'build') await play()
say(half === 'build' ? 'both setups are built' : 'all of it holds')
