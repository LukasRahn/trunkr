#!/usr/bin/env node
// The app is killed hard while agents work, and started again (docs/development.md): who goes on, who
// waits, who hears what, and how often. The real app and its real files; the agents are made up
// (agent.mjs is Claude Code, others.mjs Codex and OpenCode), in a home of its own.
//
//   node ci/restart/run.mjs <app binary> [case …]
//
// Under a virtual display (xvfb-run) or on a desktop of its own: it opens windows. Writes
// restart/<case>/ (each run's pictures and results); exits 1 when a case failed.
import { execFileSync, spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const here = import.meta.dirname
const windows = process.platform === 'win32'
const [binary, ...wanted] = process.argv.slice(2)
if (!binary) { console.error('usage: node ci/restart/run.mjs <app binary> [case …]'); process.exit(2) }
const app = path.resolve(binary)
const results = path.resolve(process.env.OUT ?? 'restart')
const nap = (ms) => new Promise((go) => setTimeout(go, ms))
const read = (file) => { try { return fs.readFileSync(file, 'utf8') } catch { return '' } }
const lives = (pid) => { try { process.kill(pid, 0); return true } catch { return false } }
const kill = (pid) => { try { process.kill(pid, 'SIGKILL') } catch { /* it is gone */ } }

/** A computer of its own: a home, a shop, two tabs with an agent each, a chat and a terminal. */
class World {
  constructor(name, agent = 'claude') {
    this.runs = 0
    this.out = path.join(results, name)
    fs.rmSync(this.out, { recursive: true, force: true })
    this.home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'restart-')))
    this.data = path.join(this.home, 'data')
    const shop = path.join(this.home, 'code', 'shop')
    const bin = path.join(this.home, 'bin')
    for (const dir of [this.out, this.data, shop, bin]) fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(path.join(shop, 'cart.txt'), 'one\ntwo\n')
    const program = (name, ...words) => {
      const line = [process.execPath, ...words].map((word) => `"${word}"`).join(' ')
      if (windows) fs.writeFileSync(path.join(bin, `${name}.cmd`), `@${line} %*\r\n`)
      else fs.writeFileSync(path.join(bin, name), `#!/bin/sh\nexec ${line} "$@"\n`, { mode: 0o755 })
    }
    program('claude', path.join(here, 'agent.mjs'))
    for (const other of ['codex', 'opencode']) program(other, path.join(here, 'others.mjs'), other)
    if (!windows) for (const f of ['.profile', '.bashrc']) fs.writeFileSync(path.join(this.home, f), `export PATH="${bin}:$PATH"\n`)
    const trusted = { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true }
    const projects = { [shop]: trusted, [shop.replaceAll('\\', '/')]: trusted }
    fs.writeFileSync(path.join(this.home, '.claude.json'), JSON.stringify({ hasCompletedOnboarding: true, projects }))
    const shell = windows ? 'cmd' : 'bash'
    const tab = (n, title, more) => ({ title, workspaceId: 'shop', openRoot: shop,
      tree: { type: 'leaf', id: `pane-${n}`, cwd: shop, shell, startCommand: agent, name: title, ...more } })
    fs.writeFileSync(path.join(this.data, 'trunkr.config.json'), JSON.stringify({
      version: 1,
      settings: { discordPresence: false, sounds: false, titleBarCat: false, agentChat: true, defaultAgent: agent, shell, theme: process.env.THEME ?? 'graphite' },
      workspaces: [{ id: 'shop', name: 'Shop', rootCwd: shop, shell }],
      lastLayout: { activeTab: 0, tabs: [tab(1, 'Cart', { chat: true }), tab(2, 'Mails')] },
    }))
  }

  /** Settings of the user's. */
  set(settings) {
    const file = path.join(this.data, 'trunkr.config.json')
    const config = JSON.parse(read(file))
    Object.assign(config.settings, settings)
    fs.writeFileSync(file, JSON.stringify(config))
  }

  /** The app with the scenario `script`; `more`: arguments. */
  start(script, more = []) {
    const out = path.join(this.out, `run-${++this.runs}`)
    fs.mkdirSync(out, { recursive: true })
    const file = path.join(out, 'steps.txt')
    fs.writeFileSync(file, script)
    const env = {}
    for (const [key, value] of Object.entries(process.env)) {
      if (!/^(CLAUDE|ANTHROPIC|TRUNKR|CODEX|OPENCODE|WAYLAND_DISPLAY)/i.test(key)) env[key] = value
    }
    Object.assign(env, { HOME: this.home, TRUNKR_TEST_HOME: this.home, TRUNKR_DISCORD_OFF: '1', RUST_LOG: 'info', XDG_CONFIG_HOME: '' })
    if (windows) Object.assign(env, { USERPROFILE: this.home, APPDATA: path.join(this.home, 'Roaming'), LOCALAPPDATA: path.join(this.home, 'Local') })
    const at = Object.keys(env).find((key) => key.toUpperCase() === 'PATH')
    env[at] = path.join(this.home, 'bin') + path.delimiter + env[at]
    const log = fs.openSync(path.join(out, 'app.log'), 'w')
    this.app = spawn(app, ['--data-dir', this.data, '--own-session', '--window-size', process.env.SIZE ?? '1280x800', '--script', file, '--script-out', out, ...more],
      { env, stdio: ['ignore', log, log] })
    this.app.gone = new Promise((go) => this.app.on('exit', go))
    this.last = out
  }

  /** Every word the agents heard, and when each began. */
  heard() { return read(path.join(this.home, 'heard.jsonl')).split('\n').filter(Boolean).map((l) => JSON.parse(l)) }
  /** What was said to the agent in the chat, or in the terminal. */
  said(how) { return this.heard().filter((h) => h.how === how && h.text).map((h) => h.text) }
  told(how) { return this.said(how).filter((text) => text.startsWith('[Trunkr restarted]')) }
  note() { try { return JSON.parse(read(path.join(this.data, 'at-work.json'))) } catch { return { agents: [] } } }
  /** What the note says each pane is at. */
  at() { return Object.fromEntries((this.note().agents ?? []).map((a) => [a.pane, a.at])) }
  holders() { try { return Object.values(JSON.parse(read(path.join(this.data, 'holders.json')))) } catch { return [] } }

  /** The app alone is killed; its agents and terminals run on. */
  async crash() {
    kill(this.app.pid)
    await this.app.gone
  }

  /** All of it is gone at once, as if the computer were. */
  async cut() {
    kill(this.app.pid)
    for (const holder of this.holders()) kill(holder.holder)
    for (const pid of new Set(this.heard().map((h) => h.pid))) kill(pid)
    await this.app.gone
    await until('the agents to be gone', () => this.heard().every((h) => !lives(h.pid)))
  }

  /** Windows sends the app's windows the message `number`, as at its own end; `seen`: only those the
   *  user sees, as at a click on the cross. */
  send(number, { wparam = 0, seen = false } = {}) {
    const post = `Add-Type 'using System; using System.Runtime.InteropServices; public static class W { delegate bool F(IntPtr h, IntPtr l);
      [DllImport("user32.dll")] static extern bool EnumWindows(F f, IntPtr l); [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
      [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l); [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
      public static void Send(uint pid, uint m, int w, bool seen) { EnumWindows((h, _) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && (!seen || IsWindowVisible(h))) PostMessage(h, m, (IntPtr)w, IntPtr.Zero); return true; }, IntPtr.Zero); } }'; [W]::Send(${this.app.pid}, ${number}, ${wparam}, $${seen})`
    execFileSync('powershell', ['-NoProfile', '-Command', post], { stdio: 'ignore' })
  }

  /** A click on the window's cross. */
  close() {
    if (windows) this.send(0x10, { seen: true })
    else execFileSync('wmctrl', ['-c', ':ACTIVE:'])
  }

  /** The user closes the window, which asks nothing where `question` is not given: then they say yes
   *  to that. The scenario has to end with [`World::cross`]. */
  async quits() {
    await until('the last step', () => /^ok .*picture works/m.test(read(path.join(this.last, 'script.txt'))))
    this.close()
    await Promise.race([this.app.gone, nap(20_000)])
    holds(this.app.exitCode !== null || this.app.signalCode, 'it did not close')
  }

  /** The first process of the agent in the chat, or in the terminal. */
  pid(how) { return this.heard().find((h) => h.how === how).pid }

  /** The scenario runs to its end. */
  async done() {
    const code = await this.app.gone
    const failed = read(path.join(this.last, 'script.txt')).split('\n').find((line) => line.startsWith('FAIL'))
    if (code !== 0) throw new Error(`the scenario ended with ${code}: ${failed ?? 'see app.log'}`)
  }

  async clear() {
    if (this.app && this.app.exitCode === null) kill(this.app.pid)
    for (const holder of this.holders()) kill(holder.holder)
    for (const h of this.heard()) kill(h.pid)
    await nap(300)
    try { fs.rmSync(this.home, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }) } catch { /* a folder of the system's temporary files */ }
  }
}

async function until(what, holds, limit = 60_000) {
  const end = Date.now() + limit
  while (!holds()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`)
    await nap(100)
  }
}
const is = (got, want, what) => {
  const [a, b] = [JSON.stringify(got), JSON.stringify(want)]
  if (a !== b) throw new Error(`${what}: ${a}, not ${b}`)
}
const holds = (yes, what) => { if (!yes) throw new Error(what) }

const names = { claude: 'Claude Code', codex: 'Codex', opencode: 'OpenCode' }
const fieldOf = (agent) => `wait "Message ${names[agent]}" 60s\npause 1s\nclick "Message ${names[agent]}"\n`
const field = fieldOf('claude')
const types = (text) => `type "${text}"\nkeys enter\npause 500ms\n`
const both = (agent) => `${fieldOf(agent)}${types('work on the cart')}click "Mails"\npause 1s\n${types('work on the mails')}pause 200s\n`
const rest = 'pause 200s\n'
/** To the chat's tab, which has the project's name. */
const cart = 'click 350,60\npause 1s\n'

/** To the terminal's. */
const mails = 'click "Mails"\npause 1s\n'
const home = 'keys ctrl-shift-h\npause 1s\n'

/** The user is done with the window, and [`World.quits`] closes it. */
const cross = `pause 1s\npicture works\npause 200s\n`

/** Both agents work, and the app has written that down. */
async function atWork(world, agent = 'claude') {
  world.start(both(agent))
  await until('both to work', () => world.said('chat').length && world.said('terminal').length)
  await until('the note', () => Object.values(world.at()).join() === 'works,works')
  // The session has their conversations a moment later; the note alone has to do as well.
  await nap(1000)
}

/** The first turn of each breaks off for the reason `why`, which it says as `line`. Once that is over
 *  the user lets both go on, with the keys. */
async function breaksOff(world, why, line) {
  await atWork(world)
  await world.cut()
  const file = path.join(world.home, 'breaks')
  fs.writeFileSync(file, why)
  world.start(`wait "${line}" 60s\npause 5s\npicture terminal\n${cart}pause 1s\npicture chat\n${home}pause 1s\npicture home\npause 3s\n`
    + `keys ctrl-k\npause 1s\ntype "waiting agents"\npause 1s\npicture keys\nkeys enter\npause 15s\npicture back\n`)
  await until('the pictures', () => /^ok .*picture home/m.test(read(path.join(world.last, 'script.txt'))))
  is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told')
  is(world.note().agents.map((a) => a.waits), [why, why], 'who waits')
  fs.rmSync(file)
  await world.done()
  is([world.told('chat').length, world.told('terminal').length], [2, 2], 'told by the user')
  is(world.note().agents, [], 'who waits still')
}

const cases = {
  /** The app alone is killed: neither agent stops, neither is told anything, and the next start stops
   *  a turn and begins another with the one in the chat. */
  async turn(world) {
    await atWork(world)
    const pids = [world.pid('chat'), world.pid('terminal')]
    await world.crash()
    holds(pids.every(lives), 'an agent ended with the app')
    world.start(`wait "I begin with" 60s\npause 3s\npicture kept\n${cart}wait "I begin with the cart" 60s\npause 1s\npicture back\n`
      + `click "Message Claude Code"\nkeys escape\npause 400ms\nkeys escape\npause 2s\n${types('and the tests')}wait "Done: and the tests" 30s\npicture on\n`)
    await world.done()
    is(world.said('chat'), ['work on the cart', 'and the tests'], 'the chat heard')
    is(world.said('terminal'), ['work on the mails'], 'the terminal heard')
    is(new Set(world.heard().map((h) => h.pid)).size, 2, 'the processes')
  },

  /** The window is closed while the agent of a chat works, and nothing is asked: it gets done alone,
   *  and the next start shows what it said, tells it nothing and goes on with it. */
  async closed(world) {
    world.start(`${field}${types('look slowly at the cart')}${cross}`)
    await world.quits()
    const pid = world.pid('chat')
    holds(lives(pid), 'the agent ended with the app')
    is(world.note().agents.map((a) => a.kept), [true], 'who runs on')
    await nap(9000)
    world.start(`wait "Done: look slowly" 60s\npause 4s\npicture done\nclick "Message Claude Code"\n${types('and the tests')}wait "Done: and the tests" 30s\npicture on\n`)
    await world.done()
    is(world.said('chat'), ['look slowly at the cart', 'and the tests'], 'the chat heard')
    is(new Set(world.heard().filter((h) => h.how === 'chat').map((h) => h.pid)).size, 1, 'the processes')
    is(world.note().agents, [], 'at work')
  },

  /** What an agent asks stands open while the app is closed, once, and is answered after the next
   *  start. */
  async 'asks-on'(world) {
    world.start(`${field}${types('ask me')}wait "Which currency" 20s\n${cross}`)
    await world.quits()
    world.start(`wait "Which currency" 60s\npause 4s\npicture question\nclick "By country"\npause 500ms\nkeys enter\nwait "Done: ask me" 30s\npicture answered\n`)
    await world.done()
    is(world.said('chat'), ['ask me'], 'the chat heard')
    is(new Set(world.heard().filter((h) => h.how === 'chat').map((h) => h.pid)).size, 1, 'the processes')
  },

  /** A chat at rest ends with the app, unasked, and the next start has its conversation. */
  async rests(world) {
    world.start(`${field}${types('look at the cart')}wait "Done: look at" 20s\n${cross}`)
    await world.quits()
    await until('the agent to end', () => !lives(world.pid('chat')), 10_000)
    world.start('wait "Done: look at" 60s\npause 4s\npicture rests\n')
    await world.done()
    is(world.said('chat'), ['look at the cart'], 'the chat heard')
  },

  /** The first start after the update from a version that wrote no note and ended its chats: the one
   *  that was cut off goes on, and hears that it was an update. */
  async 'first-update'(world) {
    world.start(`${field}${types('work on the cart')}${cross}`)
    await world.quits()
    for (const holder of world.holders()) kill(holder.holder)
    kill(world.pid('chat'))
    const [note, file] = ['at-work.json', 'trunkr.config.json'].map((name) => path.join(world.data, name))
    fs.rmSync(note)
    const config = JSON.parse(read(file))
    config.ui = { ...config.ui, lastSeenVersion: '0.73.1' }
    fs.writeFileSync(file, JSON.stringify(config))
    world.start(rest)
    await until('the word', () => world.told('chat').length)
    await nap(5000)
    is(world.told('chat').length, 1, 'told')
    holds(world.told('chat')[0].includes('restarted for an update'), world.told('chat')[0])
  },

  /** Everything is gone at once: both go on, one after the other, each with its conversation. */
  async cut(world, agent) {
    await atWork(world, agent)
    const first = world.heard().map((h) => h.session)
    await world.cut()
    world.start(rest)
    await until('both to be told', () => world.told('chat').length && world.told('terminal').length)
    await nap(12_000)
    is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told')
    is(world.heard().filter((h) => h.starts === 'again').length, 2, 'started again')
    holds(world.heard().every((h) => first.includes(h.session)), 'a conversation was lost')
    const [a, b] = world.heard().filter((h) => h.starts === 'again').map((h) => h.at)
    holds(Math.abs(a - b) > 800, 'both came back at once')
    await until('nobody to be at work', () => !world.note().agents.length)
  },

  /** What waited in the chat goes out behind the word on the restart, in its order, once each. */
  async queue(world) {
    world.start(`${field}${types('work on the cart')}${types('then the mails')}${types('and the tests')}picture queued\npause 200s\n`)
    await until('the queue', () => /^ok .*picture queued/m.test(read(path.join(world.last, 'script.txt'))))
    await nap(4000)
    await world.cut()
    world.start('pause 20s\npicture after\npause 200s\n')
    await until('all of it', () => world.said('chat').length >= 4)
    await nap(5000)
    const said = world.said('chat').map((text) => (text.startsWith('[Trunkr restarted]') ? 'restarted' : text))
    is(said, ['work on the cart', 'restarted', 'then the mails', 'and the tests'], 'the chat heard')
  },

  /** Stop on the line of each: both rest in their conversations, and nobody is told at the next start. */
  async stop(world) {
    fs.writeFileSync(path.join(world.home, 'long'), '')
    await atWork(world)
    await world.cut()
    world.start(`wait "Restarted, going on" 60s\npause 4s\nhover "Restarted, going on"\npause 1500ms\npicture terminal\nclick "Stop"\npause 2s\npicture terminal-stopped\n`
      + `${cart}wait "I looked" 30s\npause 1s\nhover "Restarted, going on"\npause 1500ms\npicture chat\nclick "Stop"\npause 2s\npicture chat-stopped\n${home}picture home\npause 1s\n`)
    await world.done()
    is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told')
    is(world.note().agents, [], 'at work')
    await world.cut()
    world.start(rest)
    await nap(15_000)
    is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told again')
  },

  /** The user wants to be asked: each says so under its pane, "Go on" there has it go on, and the
   *  cross leaves it at rest. */
  async ask(world) {
    world.set({ goOnAfterRestart: 'ask' })
    await atWork(world)
    await world.cut()
    world.start(`wait "2 agents wait" 60s\npause 8s\nhover "Waits for your go"\npause 1500ms\npicture terminal\n${cart}picture chat\n${home}pause 1s\npicture home\n${home}`
      + `${mails}click "Go on"\npause 5s\npicture goes-on\n${cart}pause 200s\n`)
    await until('the terminal to go on', () => world.told('terminal').length, 90_000)
    await nap(12_000)
    is(world.told('chat'), [], 'told without the user')
    is(world.note().agents.map((a) => a.waits), ['setting'], 'who waits')
  },

  /** The user wants nobody to go on: each rests in its conversation, and nothing is said of it. In
   *  Settings they change their mind. */
  async never(world) {
    world.set({ goOnAfterRestart: 'never' })
    await atWork(world)
    await world.cut()
    world.start(`wait "A made-up agent" 60s\npause 8s\npicture terminal\n${cart}pause 1s\npicture chat\n`
      + 'keys ctrl-k\npause 1s\ntype "go on after"\npause 1s\npicture found\nkeys enter\npause 2s\npicture setting\nclick "By itself"\npause 2s\npicture itself\n')
    await world.done()
    is([world.told('chat'), world.told('terminal')], [[], []], 'told')
    is(JSON.parse(read(path.join(world.data, 'trunkr.config.json'))).settings.goOnAfterRestart, 'itself', 'the setting')
    is(world.heard().filter((h) => h.starts === 'again').length, 2, 'its conversation')
  },

  /** Their folder is gone: both say so, and go on once it is back and the user says go. */
  async folder(world) {
    await atWork(world)
    await world.cut()
    const [shop, away] = [path.join(world.home, 'code', 'shop'), path.join(world.home, 'code', 'away')]
    fs.renameSync(shop, away)
    world.start(`pause 12s\npicture terminal\n${cart}picture chat\n${home}pause 1s\npicture home\nwait "Its folder is not there" 1s\npicture ready\npause 4s\nclick "Go on with all"\npause 15s\npicture back\n`)
    await until('the pictures', () => /^ok .*picture ready/m.test(read(path.join(world.last, 'script.txt'))))
    is([world.told('chat'), world.told('terminal')], [[], []], 'told')
    is(world.note().agents.map((a) => a.waits), ['folder', 'folder'], 'who waits')
    fs.renameSync(away, shop)
    await world.done()
    is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told by the user')
  },

  /** Nobody can be reached: each says so, and goes on where the user says so later. */
  async offline(world) { await breaksOff(world, 'offline', 'No connection') },

  /** Signed out: the chat has its Sign in, the terminal says it, and nobody is told twice at once. */
  async 'signed-out'(world) { await breaksOff(world, 'signed-out', 'Signed out') },

  /** Its plan is used up: until when is said once, and it waits. */
  async limit(world) {
    await atWork(world)
    await world.cut()
    fs.writeFileSync(path.join(world.home, 'breaks'), 'limit')
    world.start(`pause 15s\npicture terminal\n${cart}pause 1s\npicture chat\n${home}pause 1s\npicture home\n`)
    await world.done()
    is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told')
    is(world.note().agents.map((a) => a.waits), ['limit', 'limit'], 'who waits')
  },

  /** What waits in a chat for the end of a limit goes out after a restart too: once the plan has room
   *  again, in its order, once each, and nothing else is said. */
  async waiting(world) {
    const resets = Math.floor(Date.now() / 1000) + 60
    fs.writeFileSync(path.join(world.home, 'breaks'), `limit ${resets}`)
    world.start(`${field}${types('look at the cart')}${types('then the mails')}${types('and the tests')}wait "What waits goes out" 20s\npause 1s\npicture limit\npause 200s\n`)
    await until('the limit', () => /^ok .*picture limit/m.test(read(path.join(world.last, 'script.txt'))))
    is(world.said('chat'), ['look at the cart'], 'the chat heard')
    await nap(2000)
    await world.cut()
    world.start('wait "What waits goes out" 40s\npicture waits\npause 200s\n')
    await until('all of it', () => world.said('chat').length >= 3, 120_000)
    await nap(5000)
    is(world.said('chat'), ['look at the cart', 'then the mails', 'and the tests'], 'the chat heard')
    const [first] = world.heard().filter((h) => h.text === 'then the mails')
    holds(first.at >= resets * 1000, 'it went out too early')
  },

  /** Both wait for the user: they come back waiting, with the question, and hear nothing. */
  async question(world) {
    world.start(`${field}${types('ask me')}click "Mails"\npause 1s\n${types('push it')}pause 200s\n`)
    await until('both to ask', () => Object.values(world.at()).join() === 'asks,asks')
    await nap(1500)
    await world.cut()
    world.start(`wait "It waited for you" 60s\npause 10s\npicture card\n${cart}wait "Which currency" 10s\npause 1s\npicture question\n`
      + 'click "By country"\npause 500ms\npicture chosen\nkeys enter\npause 6s\npicture answered\n')
    await until('the questions', () => /^ok .*picture question/m.test(read(path.join(world.last, 'script.txt'))))
    is([world.told('chat'), world.told('terminal')], [[], []], 'told')
    is(Object.values(world.at()), ['asks', 'asks'], 'at')
    await world.done()
    const answers = world.said('chat').slice(1)
    holds(answers.length === 1 && answers[0].includes('My answer: By country'), `the answer: ${answers}`)
  },

  /** A chat waits for the user's leave to run something, which nobody can give any more: a card says
   *  what for, and "Ask again" has the agent put it for itself. */
  async leave(world, agent = 'claude') {
    world.start(`${fieldOf(agent)}${types('push it')}pause 200s\n`)
    await until('it to ask', () => world.at()['pane-1'] === 'asks')
    await nap(1500)
    await world.cut()
    world.start('wait "It waited for you" 60s\npause 10s\npicture card\nclick "Ask again"\npause 12s\npicture asked\n')
    await until('the card', () => /^ok .*picture card/m.test(read(path.join(world.last, 'script.txt'))))
    is(world.told('chat'), [], 'told without the user')
    await world.done()
    const told = world.told('chat')
    holds(told.length === 1 && told[0].includes('Put it to them again'), `told: ${told}`)
  },

  /** Killed twice within minutes: nobody goes on by itself, until the user says so. */
  async twice(world) {
    fs.writeFileSync(path.join(world.home, 'long'), '')
    await atWork(world)
    await world.cut()
    world.start(rest)
    await until('both to go on', () => world.told('chat').length && world.told('terminal').length)
    await until('the note', () => Object.values(world.at()).join() === 'works,works')
    await world.cut()
    world.start('wait "2 agents wait" 60s\npause 12s\npicture waits\nclick "Go on"\npause 12s\npicture goes-on\n')
    await until('the line', () => /^ok .*picture waits/m.test(read(path.join(world.last, 'script.txt'))))
    is([world.told('chat').length, world.told('terminal').length], [1, 1], 'told without the user')
    await world.done()
    is([world.told('chat').length, world.told('terminal').length], [2, 2], 'told by the user')
  },

  /** Who waits for the user still does when the app alone is killed again and again, and its
   *  terminal ran on at rest. Who works does that too. */
  async waits(world) {
    fs.writeFileSync(path.join(world.home, 'long'), '')
    world.start(`${field}${types('work on the cart')}click "Mails"\npause 1s\n${types('push it')}pause 200s\n`)
    await until('the turn and the question', () => Object.values(world.at()).join() === 'works,asks')
    await nap(1500)
    await world.cut()
    world.start('wait "It waited for you" 60s\npause 200s\n')
    await until('the chat to go on', () => world.told('chat').length && world.at()['pane-1'] === 'works')
    await until('the card', () => /^ok .*It waited/m.test(read(path.join(world.last, 'script.txt'))))
    await until('its place in the note', () => world.note().agents.some((a) => a.waits === 'asked'))
    for (const picture of ['once', 'again']) {
      await world.crash()
      world.start(`wait "It waited for you" 60s\npause 35s\npicture ${picture}\npause 200s\n`)
      await until('it to wait', () => new RegExp(`^ok .*picture ${picture}`, 'm').test(read(path.join(world.last, 'script.txt'))), 120_000)
      is(world.note().agents.map((a) => a.waits ?? a.at), ['works', 'asked'], 'who waits')
      is([world.told('chat').length, world.told('terminal').length], [1, 0], 'told')
    }
  },

  /** A turn the user stopped stays stopped. */
  async stopped(world) {
    world.start(`${field}${types('work on the cart')}pause 1s\nkeys escape\npause 400ms\nkeys escape\npause 200s\n`)
    await until('the turn', () => world.said('chat').length && world.at()['pane-1'] === 'works')
    await until('its end', () => !world.note().agents.length)
    await nap(1000)
    await world.cut()
    world.start('wait "Message Claude Code" 60s\npause 12s\npicture stopped\n')
    await world.done()
    is(world.told('chat'), [], 'told')
  },

  /** So does one beside which something of its own ran on. */
  async 'stopped-beside'(world) {
    world.start(`${field}${types('check the shop and work on the cart')}pause 2s\nkeys escape\npause 400ms\nkeys escape\npause 200s\n`)
    await until('the turn', () => world.at()['pane-1'] === 'works')
    await until('its end', () => !world.note().agents.length)
    await nap(1000)
    await world.cut()
    world.start('wait "Message Claude Code" 60s\npause 12s\npicture stopped\n')
    await world.done()
    is(world.told('chat'), [], 'told')
  },

  /** The user wants nothing to run on: the window asks first, the chat ends, goes on at the next
   *  start and hears that it was a quit. */
  async quit(world) {
    world.set({ keepTerminals: 'never' })
    world.start(`${field}${types('work on the cart')}pause 2s\npicture works\nwait "Quit Trunkr?" 30s\nwait "goes on with the next start" 1s\npause 500ms\npicture asks\nkeys tab, enter\npause 20s\n`)
    await until('the turn', () => /^ok .*picture works/m.test(read(path.join(world.last, 'script.txt'))))
    world.close()
    await world.app.gone
    is(world.note().end?.way, 'quit', 'the end')
    await until('the agent to end', () => !lives(world.pid('chat')), 10_000)
    world.start(rest)
    await until('the word', () => world.told('chat').length)
    holds(world.told('chat')[0].includes('Trunkr was quit at'), world.told('chat')[0])
  },

  /** The user signs out of Windows, and all of it goes: they hear that it was the computer. */
  async computer(world) {
    if (!windows) return
    await atWork(world)
    world.send(0x16, { wparam: 1 })
    await until('the end', () => world.note().end?.way === 'computer', 15_000)
    await world.cut()
    is(Object.values(world.at()), ['works', 'works'], 'at')
    world.start(rest)
    await until('both to be told', () => world.told('chat').length && world.told('terminal').length)
    for (const text of [...world.told('chat'), ...world.told('terminal')]) holds(text.includes('The computer was shut down'), text)
  },

  /** Its turn was over, and what it had started ran on: it hears that this is gone too. */
  async background(world) {
    world.start(`${field}${types('check the shop')}pause 200s\n`)
    await until('the command', () => world.at()['pane-1'] === 'runs')
    await nap(1000)
    await world.cut()
    world.start(rest)
    await until('the word', () => world.told('chat').length)
    const [told] = world.told('chat')
    holds(told.includes('Your turn was over there') && told.includes('1 background command of yours stopped too'), told)
  },

  /** It rests beside a server that it started: it waits for nothing, and stays at rest. */
  async server(world) {
    world.start(`${field}${types('serve the shop')}pause 200s\n`)
    await until('its turn', () => world.said('chat').length)
    await nap(3000)
    is(world.at(), {}, 'at work')
    await world.cut()
    world.start('wait "Message Claude Code" 60s\npause 12s\npicture rests\n')
    await world.done()
    is(world.told('chat'), [], 'told')
  },

  /** What is left of the note is half of one: the app starts, and tells nobody. */
  async half(world) {
    await atWork(world)
    await world.cut()
    const file = path.join(world.data, 'at-work.json')
    fs.writeFileSync(file, read(file).slice(0, 180))
    world.start('wait "A made-up agent" 60s\npause 8s\npicture half\n')
    await world.done()
    is([world.told('chat'), world.told('terminal')], [[], []], 'told')
    holds(world.note().version === 1, 'no new note')
  },
}

// The same with the other agents: each keeps its conversations, and says what it is at, in its own way.
for (const other of ['codex', 'opencode']) {
  for (const name of ['cut', 'leave']) cases[`${name}-${other}`] = Object.assign((world) => cases[name](world, other), { agent: other })
}

let failed = 0
for (const name of wanted.length ? wanted : Object.keys(cases)) {
  if (!cases[name]) { console.error(`no case ${name}: ${Object.keys(cases).join(' ')}`); process.exit(2) }
  const world = new World(name, cases[name].agent)
  const began = Date.now()
  try {
    await cases[name](world)
    console.log(`ok   ${name} (${Math.round((Date.now() - began) / 1000)} s)`)
  } catch (e) {
    failed++
    console.log(`FAIL ${name}: ${e.message}`)
    fs.writeFileSync(path.join(world.out, 'heard.jsonl'), read(path.join(world.home, 'heard.jsonl')))
    fs.writeFileSync(path.join(world.out, 'at-work.json'), read(path.join(world.data, 'at-work.json')))
  } finally {
    await world.clear()
  }
}
process.exit(failed ? 1 : 0)
