// The OpenCode plugin (#283): `node --test crates/pulse/opencode-plugin.test.mjs`.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const SRC = readFileSync(new URL('./opencode-plugin.js', import.meta.url), 'utf8')
// As a data URL: an ES module whatever package.json says, as Bun loads it in OpenCode.
const mod = await import('data:text/javascript,' + encodeURIComponent(SRC))

const PANE = { MANIFOLD_PANE_ID: 'pane-3' }

// A terminal that keeps what is written to it.
function tty(isTTY = true) {
  const writes = []
  return { isTTY, writes, write: (s) => { writes.push(s) } }
}

function lines(out) {
  return out.writes.map((w) => {
    assert.match(w, /^\x1b\]777;manifold;.*\x07$/)
    return JSON.parse(w.slice('\x1b]777;manifold;'.length, -1))
  })
}

// A process whose exit the test fires.
function proc() {
  const handlers = {}
  return { on: (name, fn) => { handlers[name] = fn }, exit: () => handlers.exit && handlers.exit() }
}

function plugin(env = PANE, out = tty(), p = proc()) {
  return { hooks: mod.ManifoldPulse.pulseHooks(env, out, p), out, proc: p }
}

const status = (sessionID, type) =>
  ({ event: { type: 'session.status', properties: { sessionID, status: { type } } } })
const idle = (sessionID) => ({ event: { type: 'session.idle', properties: { sessionID } } })

test('OpenCode loads one plugin from the file: nothing else is exported', () => {
  assert.deepEqual(Object.keys(mod), ['ManifoldPulse'])
  assert.equal(typeof mod.ManifoldPulse, 'function')
})

test('only a TTY in a Manifold pane gets a line', async () => {
  for (const [env, out] of [[{}, tty()], [PANE, tty(false)], [{ MANIFOLD_PANE_ID: '' }, tty()]]) {
    const { hooks } = plugin(env, out)
    await hooks.event(status('s', 'busy'))
    assert.deepEqual(out.writes, [], JSON.stringify(env))
  }
})

test('a turn: ready, working with the tool, approval, done', async () => {
  const { hooks, out } = plugin()
  await hooks.event(status('s', 'busy'))
  await hooks['tool.execute.before']({ tool: 'bash', sessionID: 's' }, { args: { command: 'npm  test' } })
  await hooks['tool.execute.before']({ tool: 'edit', sessionID: 's' }, { args: { filePath: '/w/src/a.ts' } })
  await hooks.event({ event: { type: 'permission.asked', properties: { sessionID: 's' } } })
  await hooks.event({ event: { type: 'permission.replied', properties: { sessionID: 's' } } })
  await hooks.event(status('s', 'idle'))
  await hooks.event(idle('s'))
  const got = lines(out).map((l) => [l.k, l.detail ?? null, l.needsApproval ?? false])
  assert.deepEqual(got, [
    ['ready', null, false],
    ['thinking', null, false],
    ['shell', 'npm test', false],
    ['editing', 'a.ts', false],
    ['input', null, true],
    ['thinking', null, false],
    ['done', null, false]
  ])
  for (const l of lines(out)) assert.equal(l.agent, 'opencode')
})

test('a stopped turn ends at the prompt, not done', async () => {
  const { hooks, out } = plugin()
  await hooks.event(status('s', 'busy'))
  const error = { name: 'MessageAbortedError' }
  await hooks.event({ event: { type: 'session.error', properties: { sessionID: 's', error } } })
  await hooks.event(status('s', 'idle'))
  await hooks.event(idle('s'))
  assert.deepEqual(lines(out).map((l) => l.k), ['ready', 'thinking', 'ready'])
})

test("a subagent's idle is not the end of the pane's turn", async () => {
  const { hooks, out } = plugin()
  await hooks.event(status('main', 'busy'))
  const child = { id: 'kid', parentID: 'main' }
  await hooks.event({ event: { type: 'session.created', properties: { info: child } } })
  await hooks.event(status('kid', 'busy'))
  await hooks['tool.execute.before']({ tool: 'read', sessionID: 'kid' }, { args: { filePath: 'b.rs' } })
  await hooks.event(status('kid', 'idle'))
  assert.deepEqual(lines(out).map((l) => l.k), ['ready', 'thinking', 'reading'])
  await hooks.event(status('main', 'idle'))
  assert.equal(lines(out).at(-1).k, 'done')
})

test("a subagent's permission request is the pane's: needs approval, then working", async () => {
  const { hooks, out } = plugin()
  await hooks.event(status('main', 'busy'))
  const child = { id: 'kid', parentID: 'main' }
  await hooks.event({ event: { type: 'session.created', properties: { info: child } } })
  await hooks.event({ event: { type: 'permission.asked', properties: { sessionID: 'kid' } } })
  await hooks.event({ event: { type: 'permission.replied', properties: { sessionID: 'kid' } } })
  await hooks.event(status('kid', 'idle'))
  const got = lines(out).map((l) => [l.k, l.needsApproval ?? false])
  assert.deepEqual(got, [['ready', false], ['thinking', false], ['input', true], ['thinking', false]])
  await hooks.event(status('main', 'idle'))
  assert.equal(lines(out).at(-1).k, 'done')
})

test("OpenCode's exit frees the pane: idle", async () => {
  const { hooks, out, proc } = plugin()
  await hooks.event(status('s', 'busy'))
  await hooks.event(status('s', 'idle'))
  proc.exit()
  assert.deepEqual(lines(out).map((l) => l.k), ['ready', 'thinking', 'done', 'idle'])
  // Without a process to listen to (or outside a pane) nothing breaks.
  mod.ManifoldPulse.pulseHooks(PANE, tty(), undefined)
  mod.ManifoldPulse.pulseHooks({}, tty(), proc)
})

test('an idle without a turn says nothing; junk events are ignored', async () => {
  const { hooks, out } = plugin()
  for (const event of [undefined, null, 'x', {}, { type: 'session.status' }, { type: 'message.updated' }]) {
    await hooks.event({ event })
  }
  await hooks.event(status('s', 'idle'))
  await hooks.event(idle('s'))
  await hooks['tool.execute.before'](undefined, undefined)
  assert.deepEqual(lines(out).map((l) => l.k), ['ready', 'tool'])
})

test('a terminal that throws on write does not break OpenCode', async () => {
  const out = { isTTY: true, write: () => { throw new Error('EPIPE') } }
  const hooks = mod.ManifoldPulse.pulseHooks(PANE, out)
  await hooks.event(status('s', 'busy'))
})
