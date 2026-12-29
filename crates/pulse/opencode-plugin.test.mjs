// The OpenCode plugin (#283): `node --test crates/pulse/opencode-plugin.test.mjs`.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const SRC = readFileSync(new URL('./opencode-plugin.js', import.meta.url), 'utf8')
// As a data URL: an ES module whatever package.json says, as Bun loads it in OpenCode.
const mod = await import('data:text/javascript,' + encodeURIComponent(SRC))

const PANE = { TRUNKR_PANE_ID: 'pane-3' }

// A terminal that keeps what is written to it.
function tty(isTTY = true) {
  const writes = []
  return { isTTY, writes, write: (s) => { writes.push(s) } }
}

function lines(out) {
  return out.writes.map((w) => {
    assert.match(w, /^\x1b\]777;trunkr;.*\x07$/)
    return JSON.parse(w.slice('\x1b]777;trunkr;'.length, -1))
  })
}

// A process whose exit the test fires.
function proc() {
  const handlers = {}
  return { on: (name, fn) => { handlers[name] = fn }, exit: () => handlers.exit && handlers.exit() }
}

function plugin(env = PANE, out = tty(), p = proc(), formerBeside = false) {
  return { hooks: mod.TrunkrPulse.pulseHooks(env, out, p, formerBeside), out, proc: p }
}

const status = (sessionID, type) =>
  ({ event: { type: 'session.status', properties: { sessionID, status: { type } } } })
const idle = (sessionID) => ({ event: { type: 'session.idle', properties: { sessionID } } })
const asked = (what, sessionID, id) =>
  ({ event: { type: `${what}.asked`, properties: { id, sessionID } } })
const replied = (what, sessionID, requestID, how = 'replied') =>
  ({ event: { type: `${what}.${how}`, properties: { sessionID, requestID } } })
const subagent = (id, parentID) =>
  ({ event: { type: 'session.created', properties: { info: { id, parentID } } } })
const read = (sessionID) => [{ tool: 'read', sessionID }, { args: { filePath: 'b.rs' } }]

// The time a permission stands before it is said, passed by the test itself.
function clock(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  return () => t.mock.timers.tick(500)
}

test('OpenCode loads one plugin from the file: nothing else is exported', () => {
  assert.deepEqual(Object.keys(mod), ['TrunkrPulse'])
  assert.equal(typeof mod.TrunkrPulse, 'function')
})

test('only a TTY in a Trunkr pane gets a line', async () => {
  for (const [env, out] of [[{}, tty()], [PANE, tty(false)], [{ TRUNKR_PANE_ID: '' }, tty()]]) {
    const { hooks } = plugin(env, out)
    await hooks.event(status('s', 'busy'))
    assert.deepEqual(out.writes, [], JSON.stringify(env))
  }
})

test('a pane from under the former name gets its line, unless the former plugin runs beside', async () => {
  const former = { MANIFOLD_PANE_ID: 'pane-9' }
  // Both sets of variables: the former app was started from one of our panes.
  for (const env of [former, { ...PANE, ...former }]) {
    const alone = plugin(env)
    await alone.hooks.event(status('s', 'busy'))
    assert.ok(alone.out.writes.length > 0)
    for (const w of alone.out.writes) assert.match(w, /^\x1b\]777;manifold;.*\x07$/)
    const beside = plugin(env, tty(), proc(), true)
    await beside.hooks.event(status('s', 'busy'))
    assert.deepEqual(beside.out.writes, [])
  }
  const ours = plugin(PANE, tty(), proc(), true)
  await ours.hooks.event(status('s', 'busy'))
  assert.deepEqual(lines(ours.out).map((l) => l.k), ['ready', 'thinking'])
})

test('a turn: ready, working with the tool, approval, done', async (t) => {
  const stands = clock(t)
  const { hooks, out } = plugin()
  await hooks.event(status('s', 'busy'))
  await hooks['tool.execute.before']({ tool: 'bash', sessionID: 's' }, { args: { command: 'npm  test' } })
  await hooks['tool.execute.before']({ tool: 'edit', sessionID: 's' }, { args: { filePath: '/w/src/a.ts' } })
  await hooks.event(asked('permission', 's', 'per_1'))
  stands()
  await hooks.event(replied('permission', 's', 'per_1'))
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

test("the lines name the pane's conversation, a subagent's work too", async (t) => {
  const stands = clock(t)
  const { hooks, out } = plugin()
  await hooks.event(status('ses_main', 'busy'))
  const child = { id: 'ses_kid', parentID: 'ses_main' }
  await hooks.event({ event: { type: 'session.created', properties: { info: child } } })
  await hooks['tool.execute.before']({ tool: 'read', sessionID: 'ses_kid' }, { args: { filePath: 'b.rs' } })
  await hooks.event(asked('permission', 'ses_kid', 'per_1'))
  stands()
  await hooks.event(status('ses_main', 'idle'))
  // The user goes on in another one, while the first works on.
  await hooks.event(status('ses_main', 'busy'))
  await hooks.event(status('ses_next', 'busy'))
  await hooks['tool.execute.before']({ tool: 'grep', sessionID: 'ses_main' }, {})
  assert.deepEqual(lines(out).map((l) => [l.k, l.sid]), [
    ['ready', undefined],
    ['thinking', 'ses_main'],
    ['reading', 'ses_main'],
    ['input', 'ses_main'],
    ['done', 'ses_main'],
    ['thinking', 'ses_main'],
    ['thinking', 'ses_next'],
    ['reading', 'ses_next']
  ])
})

test('the title OpenCode gives a session comes with its lines', async () => {
  const { hooks, out } = plugin()
  const updated = (id, title, parentID) =>
    hooks.event({ event: { type: 'session.updated', properties: { info: { id, title, parentID } } } })
  await updated('ses_a', 'New session - 2026-12-25T10:00:00.000Z')
  await hooks.event(status('ses_a', 'busy'))
  await updated('ses_kid', 'Look around', 'ses_a')
  await updated('ses_other', 'Another one')
  await updated('ses_a', 'Fix the  login\nredirect')
  await updated('ses_a', 'Fix the  login\nredirect')
  await hooks.event(status('ses_a', 'idle'))
  // Another session of the pane has its own.
  await hooks.event(status('ses_other', 'busy'))
  assert.deepEqual(lines(out).map((l) => [l.k, l.title]), [
    ['ready', undefined],
    ['thinking', undefined],
    ['thinking', 'Fix the login redirect'],
    ['done', 'Fix the login redirect'],
    ['thinking', 'Another one']
  ])
})

// The events OpenCode 1.18 gives while its provider refuses, as measured.
test('a plan that is used up is a limit until an answer comes', async () => {
  const { hooks, out } = plugin()
  const retry = (action, next) => {
    const status = { type: 'retry', attempt: 1, message: 'm', action, next }
    return { event: { type: 'session.status', properties: { sessionID: 's', status } } }
  }
  const part = (type) =>
    ({ event: { type: 'message.part.updated', properties: { part: { sessionID: 's', type } } } })
  const last = () => lines(out).at(-1)
  await hooks.event(status('s', 'busy'))
  await hooks.event(retry(undefined, 5))
  assert.deepEqual([last().label, last().limit], ['Retrying', undefined], 'a passing refusal')
  await hooks.event(status('s', 'busy'))
  await hooks.event(retry({ reason: 'account_rate_limit', provider: 'opencode' }, 1790000000000))
  const { label, limit, until, provider, sid } = last()
  assert.deepEqual([label, limit, until, provider, sid], ['Retrying', true, 1790000000000, 'opencode', 's'])
  // The next try is no work yet, nor is what the user sends meanwhile.
  const before = out.writes.length
  await hooks.event(status('s', 'busy'))
  await hooks.event(part('text'))
  assert.equal(out.writes.length, before)
  await hooks.event(retry({ reason: 'free_tier_limit', provider: 'opencode' }, 1790000005000))
  assert.deepEqual([last().limit, last().until], [true, 1790000005000])
  await hooks.event(part('step-start'))
  assert.deepEqual([last().k, last().label, last().limit], ['thinking', 'Thinking', undefined])
  await hooks.event(status('s', 'idle'))
  assert.deepEqual([last().k, last().failed], ['done', undefined])
})

test('a turn that broke off says so', async () => {
  const { hooks, out } = plugin()
  const error = { name: 'APIError' }
  for (const broke of [true, false]) {
    await hooks.event(status('s', 'busy'))
    if (broke) await hooks.event({ event: { type: 'session.error', properties: { sessionID: 's', error } } })
    await hooks.event(status('s', 'idle'))
    const { k, failed } = lines(out).at(-1)
    assert.deepEqual([k, failed], ['done', broke || undefined])
  }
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

test("a subagent's permission request is the pane's: needs approval, then working", async (t) => {
  const stands = clock(t)
  const { hooks, out } = plugin()
  await hooks.event(status('main', 'busy'))
  const child = { id: 'kid', parentID: 'main' }
  await hooks.event({ event: { type: 'session.created', properties: { info: child } } })
  await hooks.event(asked('permission', 'kid', 'per_1'))
  stands()
  await hooks.event(replied('permission', 'kid', 'per_1'))
  await hooks.event(status('kid', 'idle'))
  const got = lines(out).map((l) => [l.k, l.needsApproval ?? false])
  assert.deepEqual(got, [['ready', false], ['thinking', false], ['input', true], ['thinking', false]])
  await hooks.event(status('main', 'idle'))
  assert.equal(lines(out).at(-1).k, 'done')
})

test("OpenCode's question waits for the user until it is answered or dismissed", async () => {
  for (const how of ['replied', 'rejected']) {
    const { hooks, out } = plugin()
    await hooks.event(status('s', 'busy'))
    await hooks.event(asked('question', 's', 'que_1'))
    const { k, needsApproval } = lines(out).at(-1)
    assert.deepEqual([k, needsApproval], ['input', undefined])
    await hooks.event(replied('question', 's', 'que_1', how))
    assert.equal(lines(out).at(-1).k, 'thinking', how)
  }
})

test('a turn that waits for the user does so until its last question is settled', async (t) => {
  const stands = clock(t)
  const { hooks, out } = plugin()
  const last = () => { const l = lines(out).at(-1); return [l.k, l.needsApproval ?? false] }
  await hooks.event(status('main', 'busy'))
  await hooks.event(subagent('one', 'main'))
  await hooks.event(subagent('two', 'one'))
  await hooks.event(asked('permission', 'one', 'per_1'))
  stands()
  assert.deepEqual(last(), ['input', true])
  // Another subagent works on beside it, and asks too.
  await hooks['tool.execute.before'](...read('two'))
  await hooks.event(status('main', 'busy'))
  assert.deepEqual(last(), ['input', true], 'a tool beside it')
  await hooks.event(asked('permission', 'two', 'per_2'))
  await hooks.event(asked('question', 'main', 'que_1'))
  stands()
  await hooks.event(replied('permission', 'one', 'per_1'))
  assert.deepEqual(last(), ['input', true], 'the other permission')
  // It ended with its permission open.
  await hooks.event(status('two', 'idle'))
  assert.deepEqual(last(), ['input', false], 'the question')
  await hooks.event(replied('question', 'main', 'que_1'))
  assert.deepEqual(last(), ['thinking', false])
  await hooks['tool.execute.before'](...read('main'))
  assert.deepEqual(last(), ['reading', false])
})

test('a permission that OpenCode answers itself is no question to the user', async (t) => {
  const stands = clock(t)
  const { hooks, out } = plugin()
  await hooks.event(status('s', 'busy'))
  await hooks['tool.execute.before'](...read('s'))
  await hooks.event(asked('permission', 's', 'per_1'))
  await hooks.event(replied('permission', 's', 'per_1'))
  stands()
  assert.deepEqual(lines(out).map((l) => l.k), ['ready', 'thinking', 'reading'])
})

test("a question ends with its turn, not with another conversation's", async (t) => {
  const stands = clock(t)
  const { hooks, out } = plugin()
  const last = () => lines(out).at(-1).k
  await hooks.event(status('s', 'busy'))
  await hooks.event(subagent('kid', 's'))
  await hooks.event(asked('question', 'kid', 'que_1'))
  await hooks.event(status('t', 'busy'))
  await hooks.event(status('t', 'idle'))
  assert.equal(last(), 'input')
  // The user stops the turn; one still held says nothing after it.
  await hooks.event(asked('permission', 's', 'per_1'))
  const error = { name: 'MessageAbortedError' }
  await hooks.event({ event: { type: 'session.error', properties: { sessionID: 's', error } } })
  await hooks.event(status('s', 'idle'))
  assert.equal(last(), 'ready')
  stands()
  assert.equal(last(), 'ready')
  await hooks.event(status('s', 'busy'))
  assert.equal(last(), 'thinking', 'the next turn')
  // OpenCode quits with one open.
  await hooks.event(asked('question', 's', 'que_2'))
  await hooks.dispose()
  assert.equal(last(), 'idle')
})

test("OpenCode's exit frees the pane: idle", async () => {
  const { hooks, out, proc } = plugin()
  await hooks.event(status('s', 'busy'))
  await hooks.event(status('s', 'idle'))
  proc.exit()
  assert.deepEqual(lines(out).map((l) => l.k), ['ready', 'thinking', 'done', 'idle'])
  // Without a process to listen to (or outside a pane) nothing breaks.
  mod.TrunkrPulse.pulseHooks(PANE, tty(), undefined)
  mod.TrunkrPulse.pulseHooks({}, tty(), proc)
})

// It runs its plugins in a worker, whose process says nothing of the exit.
test('/exit in OpenCode says so, through the only call that it makes: dispose', async () => {
  const { hooks, out, proc } = plugin()
  await hooks.event(status('s', 'busy'))
  await hooks.dispose()
  // The turn it breaks off, and an exit that does come.
  await hooks.event(status('s', 'idle'))
  await hooks.event(idle('s'))
  proc.exit()
  const got = lines(out).map((l) => [l.k, l.sid])
  assert.deepEqual(got, [['ready', undefined], ['thinking', 's'], ['idle', 's']])
})

test('plugins loaded anew (a new provider) go on with the conversation', async () => {
  const [out, kept] = [tty(), {}]
  const load = () => mod.TrunkrPulse.pulseHooks(PANE, out, proc(), false, kept)
  const before = load()
  await before.event(status('s', 'busy'))
  await before.event(status('s', 'idle'))
  await before.dispose()
  const after = load()
  await after.event(status('t', 'busy'))
  await before.event(status('s', 'busy'))
  const got = lines(out).map((l) => [l.k, l.sid])
  const first = [['ready', undefined], ['thinking', 's'], ['done', 's'], ['idle', 's']]
  assert.deepEqual(got, [...first, ['ready', 's'], ['thinking', 't']])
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

test("a shell OpenCode starts gets the user's data folder back, only on an account", async () => {
  const given = async (env) => {
    const output = { env: { OTHER: 'x' } }
    await plugin({ ...PANE, ...env }).hooks['shell.env']({ cwd: '/' }, output)
    return output.env
  }
  const db = '/home/u/.local/share/opencode/opencode.db'
  for (const home of ['/home/u/.trunkr/opencode-accounts/a-1', 'C:\\u\\.trunkr\\opencode-accounts\\a-1']) {
    const account = { XDG_DATA_HOME: home, OPENCODE_DB: db }
    assert.deepEqual(await given({ ...account, TRUNKR_XDG_DATA_HOME: '/data' }),
      { OTHER: 'x', XDG_DATA_HOME: '/data', OPENCODE_DB: '' })
    // It was not set: empty counts as that.
    for (const before of [{}, { TRUNKR_XDG_DATA_HOME: '' }]) {
      assert.deepEqual(await given({ ...account, ...before }),
        { OTHER: 'x', XDG_DATA_HOME: '', OPENCODE_DB: '' })
    }
  }
  for (const own of [{}, { XDG_DATA_HOME: '/data', OPENCODE_DB: 'my.db' }]) {
    assert.deepEqual(await given(own), { OTHER: 'x' })
  }
  await plugin().hooks['shell.env'](undefined, undefined)
})

test('a terminal that throws on write does not break OpenCode', async () => {
  const out = { isTTY: true, write: () => { throw new Error('EPIPE') } }
  const hooks = mod.TrunkrPulse.pulseHooks(PANE, out)
  await hooks.event(status('s', 'busy'))
})
