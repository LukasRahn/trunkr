// node --test crates/pulse/hook.test.mjs: the hook run as Claude Code runs it (`node hook.cjs
// <event>`, the payload on stdin). Its one invariant: it never crashes and never prints to stderr.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import { createRequire } from 'node:module'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const HOOK = fileURLToPath(new URL('hook.cjs', import.meta.url))

function tmp(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'pulse-hook-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

// This environment without what a pane (of either name) or the test runner put in it.
function cleanEnv(extra) {
  const env = { ...process.env, ...extra }
  for (const k of Object.keys(env)) {
    if ((/^(TRUNKR|MANIFOLD)_/.test(k) && !(k in extra)) || k === 'ANTHROPIC_API_KEY' || k === 'NODE_TEST_CONTEXT') delete env[k]
  }
  return env
}

// The hook in a pane whose Claude folder is `dir`. `preload` runs first in the hook's process, the
// only way a test reaches inside it.
function run(dir, event, payload, preload, extra = {}) {
  return spawnSync(process.execPath, [HOOK, event], {
    input: JSON.stringify(payload),
    encoding: 'utf8',
    timeout: 20_000,
    env: cleanEnv({
      CLAUDE_CONFIG_DIR: dir,
      TRUNKR_PANE_ID: '1',
      NODE_OPTIONS: `--require "${preload.split(path.sep).join('/')}"`,
      ...extra
    })
  })
}

test('a usage worker that cannot start still exits 0, silently, with the queued prompt (#273)', (t) => {
  const dir = tmp(t)
  fs.writeFileSync(path.join(dir, '.credentials.json'),
    JSON.stringify({ claudeAiOauth: { accessToken: 'test-token', expiresAt: Date.now() + 3_600_000 } }))
  const queue = path.join(dir, 'queue')
  fs.mkdirSync(queue)
  fs.writeFileSync(path.join(queue, '0000000001-aaa111.txt'), 'run it')
  // The worker's spawn goes to a file that does not exist, so Node takes its real asynchronous ENOENT
  // path. The preload notes how many listeners the child has when its 'error' comes, without adding
  // one itself.
  const failed = path.join(dir, 'failed')
  const preload = path.join(dir, 'fail-spawn.cjs')
  fs.writeFileSync(preload, [
    "const cp = require('child_process'), fs = require('fs')",
    'const spawn = cp.spawn',
    'cp.spawn = function (cmd, args, opts) {',
    "  if (!args || args[1] !== 'usage-refresh') return spawn.apply(this, arguments)",
    `  const child = spawn.call(this, ${JSON.stringify(path.join(dir, 'no-such-node'))}, args, opts)`,
    '  const emit = child.emit',
    '  child.emit = function (ev) {',
    `    if (ev === 'error') fs.writeFileSync(${JSON.stringify(failed)}, String(this.listenerCount('error')))`,
    '    return emit.apply(this, arguments)',
    '  }',
    '  return child',
    '}'
  ].join('\n'))

  const res = run(dir, 'stop', { session_id: 'sid-1' }, preload, { TRUNKR_USAGE: '1', TRUNKR_QUEUE_DIR: queue })

  assert.equal(fs.readFileSync(failed, 'utf8'), '1', 'the spawn failed, and the hook listened')
  assert.deepEqual([res.status, res.stderr], [0, ''])
  const out = JSON.parse(res.stdout)
  assert.equal(out.decision, 'block')
  assert.match(out.reason, /run it$/)
})

// A pane with an empty queue, and its hook event by event as Claude Code raises them: the reply,
// and the state its line carries (null for none).
function hookPane(t) {
  const dir = tmp(t)
  const queue = path.join(dir, 'queue')
  fs.mkdirSync(queue)
  const preload = path.join(dir, 'none.cjs')
  fs.writeFileSync(preload, '')
  const event = (name, payload = {}) => {
    const res = run(dir, name, { session_id: 'sid-1', ...payload }, preload, { TRUNKR_QUEUE_DIR: queue })
    assert.deepEqual([res.status, res.stderr], [0, ''])
    const out = JSON.parse(res.stdout)
    const line = out.terminalSequence
    return { out, state: line ? JSON.parse(line.slice('\x1b]777;trunkr;'.length, -1)) : null }
  }
  return { queue, event }
}

test('a turn that ends on an API error is Done, and a queued prompt waits for a real Stop (#418)', (t) => {
  const pane = hookPane(t)
  fs.writeFileSync(path.join(pane.queue, '0000000001-aaa111.txt'), 'next')
  pane.event('prompt', { prompt: 'hi' })
  const failed = pane.event('stop-failure', { error: 'rate_limit', last_assistant_message: 'API Error: Rate limit reached' })
  assert.deepEqual([failed.state.k, failed.state.label, failed.out.decision], ['done', 'Done', undefined])
  assert.match(failed.state.dur, /^\d+s$/, 'the turn is over')
  assert.deepEqual([failed.state.failed, failed.state.limit], [true, true], 'it may be a limit')
  const other = pane.event('stop-failure', { error: 'server_error' }).state
  assert.deepEqual([other.failed, other.limit], [true, undefined])
  assert.deepEqual(fs.readdirSync(pane.queue), ['0000000001-aaa111.txt'], 'StopFailure takes no decision')
  // What a subagent's calls repeat of the main agent's line says nothing of how its turn ended.
  pane.event('subagent-start', { agent_id: 'a1' })
  const mid = pane.event('stop-failure', { error: 'rate_limit' }).state
  assert.deepEqual([mid.k, mid.limit], ['subagent', true])
  const repeated = pane.event('pre', { agent_id: 'a1', tool_name: 'Read' }).state
  assert.deepEqual([repeated.k, repeated.failed, repeated.limit], ['subagent', undefined, undefined])
  pane.event('subagent-stop', { agent_id: 'a1' })
  const ended = pane.event('stop')
  assert.equal(ended.state.failed, undefined)
  assert.match(ended.out.reason, /next$/)
})

test("a Stop counts the subagents Claude Code lists, not the markers an internal agent took (#418)", (t) => {
  const pane = hookPane(t)
  fs.writeFileSync(path.join(pane.queue, '0000000001-aaa111.txt'), 'next')
  pane.event('prompt', { prompt: 'hi' })
  pane.event('subagent-start', { agent_id: 'a1' })
  const listing = [{ id: 't1', type: 'subagent', status: 'running' }]
  const kept = pane.event('subagent-stop', { agent_id: 'prompt-suggestion', background_tasks: listing }).state
  assert.equal(kept.sub, 1, "an internal agent's end leaves a1's marker where Claude Code lists its tasks")
  // An older Claude Code lists none: its end takes the oldest marker, a1's.
  assert.equal(pane.event('subagent-stop', { agent_id: 'btw' }).state.sub, undefined)
  assert.equal(pane.event('stop-failure', { agent_id: 'a1', error: 'rate_limit' }).state, null, "a subagent's error")
  const shell = { id: 't2', type: 'shell', status: 'running' }
  const mid = pane.event('stop', { background_tasks: [{ id: 't1', type: 'subagent', status: 'running' }, shell] })
  assert.deepEqual([mid.state.k, mid.state.sub, mid.out.decision], ['subagent', 1, undefined])
  const workflow = pane.event('stop', { background_tasks: [{ id: 'w1', type: 'workflow', status: 'pending' }] })
  assert.deepEqual([workflow.state.k, workflow.out.decision], ['subagent', undefined])
  // A finished subagent and a shell left running are no turn: the queued prompt goes now.
  const done = pane.event('stop', { background_tasks: [shell, { id: 't1', type: 'subagent', status: 'completed' }] })
  assert.match(done.out.reason, /next$/)
  // An older Claude Code lists nothing: the markers count, as before.
  pane.event('subagent-start', { agent_id: 'a2' })
  assert.equal(pane.event('stop').state.k, 'subagent')
})

test("a subagent's calls repeat the main agent's line, with how many run (#457)", (t) => {
  const pane = hookPane(t)
  pane.event('prompt', { prompt: 'hi' })
  const spawn = pane.event('pre', { tool_name: 'Agent', tool_input: { subagent_type: 'Explore' } }).state
  assert.deepEqual([spawn.k, spawn.detail], ['subagent', 'Explore'])
  pane.event('subagent-start', { agent_id: 'a1', agent_type: 'Explore' })
  const started = pane.event('subagent-start', { agent_id: 'a2', agent_type: 'Plan' }).state
  assert.deepEqual([started.k, started.detail, started.sub], ['subagent', 'Explore', 2])
  const call = (event, id, tool) => pane.event(event, { agent_id: id, tool_name: tool }).state
  // Their calls repeat the spawn's line, whatever the tool.
  const first = call('pre', 'a1', 'Read')
  assert.deepEqual([first.k, first.detail, first.sub], ['subagent', 'Explore', 2])
  // The main agent works on beside them: their calls repeat its line.
  const own = pane.event('pre', { tool_name: 'Bash', tool_input: { command: 'ls' } }).state
  assert.deepEqual([own.k, own.sub], ['shell', 2])
  const repeat = call('pre', 'a2', 'WebFetch')
  assert.deepEqual([repeat.k, repeat.detail, repeat.sub], ['shell', 'ls', 2])
  assert.equal(call('pre', 'prompt-suggestion', 'Read'), null, 'an internal agent started no marker')
  const left = pane.event('subagent-stop', { agent_id: 'a1' }).state
  assert.deepEqual([left.k, left.sub], ['shell', 1])
  // The main agent's own question stays up while they work.
  pane.event('pre', { tool_name: 'AskUserQuestion' })
  assert.equal(call('post', 'a2', 'Read'), null)
  // A wait that may be a subagent's ends with its next call, as before: its own question, a
  // permission prompt.
  assert.equal(call('pre', 'a2', 'AskUserQuestion').k, 'input')
  assert.equal(call('post', 'a2', 'AskUserQuestion').k, 'subagent')
  pane.event('notify', { notification_type: 'permission_prompt', message: 'Claude needs your permission' })
  assert.equal(call('post', 'a2', 'Read').k, 'subagent')
  pane.event('subagent-stop', { agent_id: 'a2' })
  const done = pane.event('stop').state
  assert.deepEqual([done.k, done.sub], ['done', undefined])
  assert.equal(pane.event('subagent-stop', { agent_id: 'btw' }).state, null, 'after the Done, nothing')
})

test('only a notification that waits on the user says so (#418)', (t) => {
  const pane = hookPane(t)
  const notify = (payload) => pane.event('notify', payload).state
  for (const type of ['elicitation_dialog', 'elicitation_url_dialog', 'agent_needs_input', 'quota_auto_resume_stale']) {
    const state = notify({ notification_type: type })
    assert.deepEqual([state.k, state.needsApproval], ['input', undefined], type)
  }
  assert.equal(notify({ notification_type: 'permission_prompt' }).needsApproval, true)
  const silent = ['idle_prompt', 'auth_success', 'auth_storage_failure', 'elicitation_complete', 'elicitation_response',
    'agent_completed', 'quota_auto_resume_fired', 'quota_auto_resume_disabled', 'plugin_notification', 'a_new_type']
  for (const type of silent) assert.equal(notify({ notification_type: type }), null, type)
  // An untyped one (an older Claude Code) by its text.
  assert.equal(notify({ message: 'Claude needs your permission to use Bash' }).needsApproval, true)
  assert.equal(notify({ message: 'Claude is waiting for your input' }), null)
  assert.equal(notify({ message: 'Something else' }).k, 'input')
})

test('a Stop that hands Claude a queued prompt reports Thinking, and its own Stop the Done', (t) => {
  const pane = hookPane(t)
  fs.writeFileSync(path.join(pane.queue, '0000000001-aaa111.txt'), 'retry')
  const handed = pane.event('stop')
  assert.equal(handed.out.decision, 'block')
  assert.deepEqual([handed.state.k, handed.state.sid, handed.state.dur], ['thinking', 'sid-1', undefined])
  const done = pane.event('stop').state
  assert.equal(done.k, 'done')
  assert.match(done.dur, /^\d+s$/, 'the queued prompt is timed as a turn of its own')
})

test('a claude the agent started takes no prompt of its pane, and says nothing of its session', (t) => {
  const pane = hookPane(t)
  const start = path.join(pane.queue, 'session-started.json')
  // As queue.rs writes it, once the app heard of the session.
  fs.writeFileSync(path.join(pane.queue, 'session-id'), 'sid-1')
  fs.writeFileSync(path.join(pane.queue, '0000000001-aaa111.txt'), 'next')
  pane.event('start')
  assert.match(fs.readFileSync(start, 'utf8'), /"sid":"sid-1"/)
  for (const name of ['start', 'stop', 'end']) {
    assert.equal(pane.event(name, { session_id: 'nested' }).out.decision, undefined, name)
  }
  assert.match(fs.readFileSync(start, 'utf8'), /"sid":"sid-1"/, 'its start still stands')
  assert.match(pane.event('stop').out.reason, /next$/, "the pane's own agent gets it")
  pane.event('end')
  assert.equal(fs.existsSync(start), false)
})

test('an exception on a later tick is swallowed, not printed', (t) => {
  const dir = tmp(t)
  // Thrown after main() returned and before stdout drained: no try/catch in the hook can see it.
  const preload = path.join(dir, 'late-throw.cjs')
  fs.writeFileSync(preload, "process.nextTick(() => { throw new Error('late') })")

  const res = run(dir, 'pre', { session_id: 'sid-1', tool_name: 'Bash' }, preload)

  assert.deepEqual([res.status, res.stderr], [0, ''])
  assert.ok(JSON.parse(res.stdout).terminalSequence)
})

test('every line carries the folder Claude works in, and nothing that is not one (#398)', () => {
  const { deriveState } = createRequire(import.meta.url)(HOOK)
  const cwd = 'C:\\code\\new-repo'
  for (const event of ['pre', 'post', 'stop', 'prompt']) {
    assert.equal(deriveState(event, { cwd }).cwd, cwd)
  }
  for (const bad of [undefined, '', 5, {}]) {
    assert.equal('cwd' in deriveState('stop', { cwd: bad }), false)
  }
})

test('says when the session itself goes into a worktree or out of one, and nothing of a subagent there', () => {
  const { deriveState } = createRequire(import.meta.url)(HOOK)
  const cwd = '/code/shop/.claude/worktrees/fix'
  const moves = (event, tool_name, more) => deriveState(event, { cwd, tool_name, ...more }).moves
  assert.equal(moves('post', 'EnterWorktree'), true)
  assert.equal(moves('post', 'ExitWorktree'), true)
  assert.equal(moves('pre', 'EnterWorktree'), undefined)
  assert.equal(moves('post', 'Bash'), undefined)
  const asks = deriveState('pre', { cwd, tool_name: 'AskUserQuestion', agent_id: 'a1' })
  assert.deepEqual([asks.k, 'cwd' in asks], ['input', false])
})

test('that backstop is installed only when the file runs as the hook, never by a require()', () => {
  const res = spawnSync(process.execPath, ['-e',
    `require(${JSON.stringify(HOOK)}); process.stdout.write(String(process.listenerCount('uncaughtException')))`],
  { encoding: 'utf8', timeout: 20_000, env: cleanEnv({}) })
  assert.deepEqual([res.status, res.stderr, res.stdout], [0, '', '0'])
})

test('the limit resets the account can use go to the cache, counted as Claude Code counts them (#679)', () => {
  const { USAGE_URL, resetsFrom, usageCacheFrom } = createRequire(import.meta.url)(HOOK)
  const asked = new URL(USAGE_URL).searchParams
  assert.deepEqual([asked.get('cedar_ember'), asked.has('skip_spend')], ['1', false])
  const now = Date.parse('2026-11-21T12:00:00Z')
  const grant = (g) => ({ id: 'g', resets_left: 1, ends_at: '2026-12-10T00:00:00Z', paused: false, ...g })
  const block = {
    eligible: true,
    grants: [
      grant(),
      grant({ resets_left: 0 }),
      grant({ paused: true }),
      grant({ ends_at: '2026-11-20T00:00:00Z' }),
      grant({ resets_left: 2, ends_at: null }),
      grant({ ends_at: 'soon' }),
      grant({ resets_left: 1.5 }),
      grant({ ends_at: '2026-12-10T09:00:00+09:00' }),
      null
    ]
  }
  // An end is kept in ISO form, whatever form the server sent it in.
  const end = '2026-12-10T00:00:00.000Z'
  const held = [{ n: 1, e: end }, { n: 2, e: null }, { n: 1, e: null }, { n: 1, e: end }]
  assert.deepEqual(resetsFrom(block, now), held)
  assert.deepEqual(resetsFrom({ ...block, eligible: false }, now), [])
  for (const bad of [undefined, null, 5, [], { eligible: true }, { eligible: true, grants: {} }]) {
    assert.deepEqual(resetsFrom(bad, now), [])
  }
  const many = { eligible: true, grants: Array.from({ length: 20 }, () => grant()) }
  assert.equal(resetsFrom(many, now).length, 8)
  const cache = usageCacheFrom({ five_hour: { utilization: 3 }, cedar_ember: block }, now)
  assert.deepEqual([cache.rs, cache.lim], [held, [{ k: 'five_hour', u: 3, r: null }]])
  assert.deepEqual(usageCacheFrom({ five_hour: { utilization: 3 } }, now).rs, [])
})

// The usage worker (`node hook.cjs usage-refresh`) against a stubbed endpoint answering 200 with
// `body`: the cache file afterwards, or null for none.
function refreshAgainst(t, dir, body) {
  const preload = path.join(dir, 'fake-usage.cjs')
  fs.writeFileSync(preload, [
    "const https = require('https'), { EventEmitter } = require('events')",
    'https.request = function (url, opts, cb) {',
    '  const req = new EventEmitter()',
    '  req.destroy = () => {}',
    '  req.end = () => {',
    '    const res = new EventEmitter()',
    '    res.statusCode = 200',
    '    res.setEncoding = () => {}',
    '    cb(res)',
    `    res.emit('data', ${JSON.stringify(body)})`,
    "    res.emit('end')",
    '  }',
    '  return req',
    '}'
  ].join('\n'))
  const res = run(dir, 'usage-refresh', {}, preload, { TRUNKR_USAGE: '1' })
  assert.deepEqual([res.status, res.stderr], [0, ''])
  const file = path.join(dir, 'trunkr-pulse', 'usage-cache.json')
  return fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : null
}

test('an answer without any limit keeps the last reading; one with limits replaces it (#739)', (t) => {
  const dir = tmp(t)
  fs.writeFileSync(path.join(dir, '.credentials.json'),
    JSON.stringify({ claudeAiOauth: { accessToken: 'test-token', expiresAt: Date.now() + 3_600_000 } }))
  fs.mkdirSync(path.join(dir, 'trunkr-pulse'))
  const last = { wk: 40, s5: 7, at: 1000, lim: [{ k: 'five_hour', u: 7, r: null }], rs: [] }
  fs.writeFileSync(path.join(dir, 'trunkr-pulse', 'usage-cache.json'), JSON.stringify(last))

  for (const body of ['{}', '{"error":{"type":"rate_limit"}}', '[]', 'null', '{"five_hour":null}']) {
    assert.deepEqual(refreshAgainst(t, dir, body), last, body)
  }
  const fresh = refreshAgainst(t, dir, '{"five_hour":{"utilization":12},"seven_day":{"utilization":50}}')
  assert.deepEqual([fresh.s5, fresh.wk, fresh.lim.map((l) => l.k)], [12, 50, ['five_hour', 'seven_day']])
  assert.ok(fresh.at > last.at)
})

// --- Beside the app's former name -----------------------------------------------------------------

// One event of the hook with just these pane variables, in a Claude folder whose settings.json
// registers `hooks`: what it says and writes.
function beside(t, hooks, env, event = 'stop') {
  const dir = tmp(t)
  const preload = path.join(dir, 'none.cjs')
  fs.writeFileSync(preload, '')
  const command = (name) => ({ hooks: [{ type: 'command', command: `node "${dir}/${name}/hook.cjs" ${event}` }] })
  fs.writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({ hooks: { Stop: hooks.map(command) } }))
  const queue = (name, text) => {
    fs.mkdirSync(path.join(dir, name))
    fs.writeFileSync(path.join(dir, name, '0000000001-aaa111.txt'), text)
    return path.join(dir, name)
  }
  const all = { TRUNKR_PANE_ID: '7', TRUNKR_QUEUE_DIR: queue('q', 'ours'), MANIFOLD_PANE_ID: '3', MANIFOLD_QUEUE_DIR: queue('fq', 'theirs') }
  const pane = Object.fromEntries(Object.entries(all).filter(([k]) => env.includes(k.split('_')[0])))
  const res = run(dir, event, { session_id: 'sid-1' }, preload, { TRUNKR_PANE_ID: '', ...pane })
  assert.deepEqual([res.status, res.stderr], [0, ''])
  const out = JSON.parse(res.stdout)
  const left = ['q', 'fq'].filter((name) => fs.readdirSync(path.join(dir, name)).length > 0)
  return { token: /^\x1b\]777;(\w+);/.exec(out.terminalSequence)?.[1], reason: out.reason, left }
}
const BOTH = ['trunkr-pulse', 'manifold-pulse']

test('a pane of this app is reported by this hook, whichever else is registered', (t) => {
  for (const hooks of [['trunkr-pulse'], BOTH]) {
    const { token, reason, left } = beside(t, hooks, ['TRUNKR'])
    assert.equal(token, 'trunkr')
    assert.match(reason, /ours$/)
    assert.deepEqual(left, ['fq'])
  }
})

test('a pane of the former app is left to its own hook, its queued prompts too', (t) => {
  // Both sets: the former app, started from a pane of this one, starts a pane.
  for (const env of [['MANIFOLD'], ['MANIFOLD', 'TRUNKR']]) {
    const { token, reason, left } = beside(t, BOTH, env)
    assert.deepEqual([token, reason, left], [undefined, undefined, ['q', 'fq']])
  }
})

test('without that hook, this one answers there, in the words of that pane', (t) => {
  for (const env of [['MANIFOLD'], ['MANIFOLD', 'TRUNKR']]) {
    const { token, reason, left } = beside(t, ['trunkr-pulse'], env)
    assert.equal(token, 'manifold')
    assert.match(reason, /theirs$/)
    assert.deepEqual(left, ['q'])
  }
})

test('outside a pane it says nothing', (t) => {
  assert.equal(beside(t, ['trunkr-pulse'], []).token, undefined)
})

test('the usage shown is the newer reading of both hooks', (t) => {
  const dir = tmp(t)
  const preload = path.join(dir, 'none.cjs')
  fs.writeFileSync(preload, '')
  const reading = (name, at, wk) => {
    fs.mkdirSync(path.join(dir, name), { recursive: true })
    fs.writeFileSync(path.join(dir, name, 'usage-cache.json'), JSON.stringify({ wk, s5: 1, at, lim: [], rs: [] }))
  }
  const week = () => {
    const out = JSON.parse(run(dir, 'prompt', { session_id: 'sid-1' }, preload, { TRUNKR_USAGE: '1' }).stdout)
    return JSON.parse(out.terminalSequence.slice('\x1b]777;trunkr;'.length, -1)).wk
  }
  const now = Date.now()
  reading('manifold-pulse', now - 3000, 40)
  assert.equal(week(), 40)
  reading('trunkr-pulse', now - 2000, 41)
  assert.equal(week(), 41)
  reading('manifold-pulse', now - 1000, 42)
  assert.equal(week(), 42)
})

test('the cache to write is the full cache, or null when it holds no limit (#739)', () => {
  const { usageCacheToWrite } = createRequire(import.meta.url)(HOOK)
  for (const body of [{}, [], { error: { type: 'x' } }, { five_hour: { utilization: 'a' } }]) {
    assert.equal(usageCacheToWrite(body, 5), null, JSON.stringify(body))
  }
  assert.deepEqual(usageCacheToWrite({ five_hour: { utilization: 3 } }, 5).lim, [{ k: 'five_hour', u: 3, r: null }])
})
