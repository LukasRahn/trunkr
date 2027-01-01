#!/usr/bin/env node
// A made-up Claude Code for run.mjs: in a chat it speaks the program's `stream-json`, in a terminal it
// reports as the program's hook does. It keeps each conversation in its own file as the real one does,
// goes on with it (`--resume`), and writes every word it hears into <home>/heard.jsonl. No model, no
// network, nothing is changed.
//
// What it does with a message goes by a word in it:
//   work    its turn runs until it is stopped, or ends with the app
//   ask     asks the user two things
//   push    asks for the user's leave to run a command
//   check   starts its tests in the background, and its turn is over; with `work` that runs on
//   serve   the same with a server, which never ends by itself
//   slowly  answers after eight seconds
//   else    answers, and its turn is over
// Told of a restart it goes on: for a moment, or on and on while <home>/long is there. While
// <home>/breaks is there every turn breaks off, for the reason that stands in it: offline, signed-out
// or limit, which `limit <seconds since 1970>` ends at that time.
import fs from 'node:fs'
import path from 'node:path'
import readline from 'node:readline'
import { randomUUID } from 'node:crypto'

const args = process.argv.slice(2)
if (args.includes('--version')) { console.log('2.1.358 (Claude Code)'); process.exit(0) }
const home = process.env.TRUNKR_TEST_HOME
const chat = args.includes('stream-json')
const after = (name) => (args.includes(name) ? args[args.indexOf(name) + 1] : undefined)
const session = after('--resume') ?? after('--session-id') ?? randomUUID()
const folder = path.join(home, '.claude', 'projects', process.cwd().replace(/[^A-Za-z0-9]/g, '-'))
const file = path.join(folder, `${session}.jsonl`)
fs.mkdirSync(folder, { recursive: true })
const note = (what) => fs.appendFileSync(path.join(home, 'heard.jsonl'),
  JSON.stringify({ at: Date.now(), pid: process.pid, how: chat ? 'chat' : 'terminal', session, ...what }) + '\n')
note({ starts: after('--resume') ? 'again' : 'new' })

let last = null
const row = (type, message, uuid = randomUUID(), more = {}) => {
  fs.appendFileSync(file, JSON.stringify({ type, uuid, parentUuid: last, isSidechain: false, sessionId: session,
    timestamp: new Date().toISOString(), cwd: process.cwd(), ...more, message }) + '\n')
  last = uuid
}
const model = 'claude-opus-5-6'
let n = Date.now()
const id = (what) => `${what}_${++n}`
const out = (m) => process.stdout.write(JSON.stringify({ session_id: session, ...m }) + '\n')
const pulse = (k, more) => process.stdout.write(`\x1b]777;trunkr;${JSON.stringify({ k, sid: session, ...more })}\x07`)
const nap = (ms) => new Promise((go) => setTimeout(go, ms))
const waits = new Map()
let stop = () => {}
const stopped = () => new Promise((go) => { stop = go })

/** The agent says one thing: a text, or a tool it calls. */
function says(content, reason) {
  const message = { id: id('msg'), type: 'message', role: 'assistant', model, content: [content], stop_reason: reason ?? null }
  row('assistant', message)
  if (chat) out({ type: 'assistant', message, parent_tool_use_id: null })
  else if (content.type === 'text') console.log(`\n${content.text}`)
}
function over() {
  if (chat) out({ type: 'result', subtype: 'success', is_error: false, result: '' })
  else { pulse('done'); process.stdout.write('\n> ') }
}
const calls = (name, input) => { const tool = { type: 'tool_use', id: id('toolu'), name, input }; says(tool, 'tool_use'); return tool }
const answered = (tool, content) => row('user', { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool.id, content }] })

/** Asks the user, and waits for the answer. */
async function asks(name, input) {
  const tool = calls(name, input)
  if (!chat) { pulse('input'); console.log(`\n${name}: waits for you`); return stopped() }
  const request_id = id('ask')
  const answer = new Promise((go) => waits.set(request_id, go))
  out({ type: 'control_request', request_id, request: { subtype: 'can_use_tool', tool_name: name, input, tool_use_id: tool.id } })
  await answer
  answered(tool, 'The user answered')
}

/** Its turn breaks off with what the service, or nobody, said; `resetsAt`: until when a limit holds. */
function breaks(why, resetsAt) {
  const [error, words, status] = {
    offline: ['unknown', 'API Error: Unable to connect to API (ConnectionRefused)'],
    'signed-out': ['authentication_failed', 'Please run /login \u00b7 API Error: 401 Invalid authentication credentials', 401],
    limit: ['rate_limit', "You've hit your session limit \u00b7 resets 11pm", 429],
  }[why]
  const message = { id: id('msg'), type: 'message', role: 'assistant', model: '<synthetic>', content: [{ type: 'text', text: words }], stop_reason: 'stop_sequence' }
  const quota = resetsAt && { quotaLimits: { status: 'rejected', resetsAt } }
  const more = { error, isApiErrorMessage: true, ...(status && { apiErrorStatus: status }), ...quota }
  row('assistant', message, undefined, more)
  if (!chat) {
    console.log(`\n${words}`)
    pulse('done', { failed: true, ...(why === 'limit' ? { limit: true } : { broke: why }) })
    return process.stdout.write('\n> ')
  }
  if (why === 'limit') out({ type: 'rate_limit_event', rate_limit_info: { status: 'rejected', rateLimitType: 'five_hour', resetsAt: resetsAt ?? Math.floor(Date.now() / 1000) + 7200 } })
  out({ type: 'assistant', message, parent_tool_use_id: null, ...more })
  out({ type: 'result', subtype: 'success', is_error: true, result: words })
}

async function hears(text, uuid) {
  note({ text })
  row('user', { role: 'user', content: text }, uuid)
  if (chat) {
    out({ type: 'command_lifecycle', command_uuid: uuid, state: 'started' })
    out({ type: 'system', subtype: 'init', model, permissionMode: after('--permission-mode') ?? 'default', cwd: process.cwd() })
  } else pulse('thinking')
  let broken = ''
  try { broken = fs.readFileSync(path.join(home, 'breaks'), 'utf8').trim() } catch { /* all is well */ }
  const [why, resetsAt] = broken.split(' ')
  if (why && !(Date.now() >= resetsAt * 1000)) {
    // Long enough to write the next message meanwhile.
    await nap(resetsAt ? 6000 : 800)
    return breaks(why, resetsAt && Number(resetsAt))
  }
  const restarted = text.startsWith('[Trunkr restarted]')
  const long = restarted ? fs.existsSync(path.join(home, 'long')) : /\bwork\b/.test(text)
  if (!restarted && /\bask\b/.test(text)) {
    const options = [{ label: 'Euro', description: 'As now' }, { label: 'By country', description: 'From the address' }]
    await asks('AskUserQuestion', { questions: [{ header: 'Currency', question: 'Which currency should new shops start with?', multiSelect: false, options }] })
  } else if (!restarted && /\bpush\b/.test(text)) {
    await asks('Bash', { command: 'git push origin main', description: 'Publish it' })
  } else if (!restarted && /\b(serve|check)\b/.test(text)) {
    const command = /\bserve\b/.test(text) ? 'npm run dev' : 'npm run test:e2e'
    const tool = calls('Bash', { command, run_in_background: true })
    out({ type: 'system', subtype: 'task_started', task_id: 'b1', tool_use_id: tool.id, task_type: 'local_bash', description: 'In the background', is_backgrounded: true })
    answered(tool, 'Running in the background')
    out({ type: 'user', parent_tool_use_id: null, message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool.id, content: 'Running in the background' }] } })
    out({ type: 'system', subtype: 'background_tasks_changed', tasks: [{ task_id: 'b1' }] })
  }
  if (long) {
    says({ type: 'text', text: restarted ? 'I looked at what is done, and go on from there.' : 'I begin with the cart.' })
    const tool = calls('Bash', { command: 'npm test', description: 'Run the tests' })
    await stopped()
    answered(tool, 'Stopped')
    row('user', { role: 'user', content: [{ type: 'text', text: '[Request interrupted by user]' }] })
    if (chat) out({ type: 'result', subtype: 'error_during_execution', terminal_reason: 'aborted_streaming', is_error: true })
    else { pulse('ready'); process.stdout.write('\n> ') }
    return
  }
  await nap(/\bslowly\b/.test(text) ? 8000 : 1200)
  says({ type: 'text', text: restarted ? 'I looked: two of three were done. Now the third is too.' : `Done: ${text.slice(0, 60)}` }, 'end_turn')
  over()
}

let busy = Promise.resolve()
const next = (text, uuid) => { busy = busy.then(() => hears(text, uuid)).catch((e) => note({ crash: String(e.stack) })) }
if (chat) {
  const lines = readline.createInterface({ input: process.stdin })
  lines.on('close', () => process.exit(0))
  lines.on('line', (line) => {
    const m = JSON.parse(line)
    if (m.type === 'control_response') return waits.get(m.response.request_id)?.(m.response.response)
    if (m.type === 'control_request') {
      const response = {
        initialize: { commands: [], models: [{ value: 'default', displayName: 'Default', description: 'Opus 5.6', resolvedModel: model, supportedEffortLevels: ['low', 'medium', 'high'] }],
          current_permission_mode: after('--permission-mode') ?? 'default', account: { tokenSource: 'oauth' } },
        get_settings: { applied: { model, effort: 'high' } },
        get_context_usage: { totalTokens: 61000, maxTokens: 200000 },
        generate_session_title: { title: 'Coupons in the cart' },
      }[m.request.subtype] ?? {}
      if (m.request.subtype === 'interrupt') stop()
      return out({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response } })
    }
    if (m.type === 'user') next(m.message.content.filter((c) => c.type === 'text').map((c) => c.text).join(' '), m.uuid)
  })
} else {
  console.log(`A made-up agent in ${process.cwd()}\n`)
  pulse('ready', { cwd: process.cwd() })
  process.stdout.write('> ')
  // The words on its start line: whatever is no switch and no switch's value.
  const own = args.filter((a, i) => !a.startsWith('-') && !['--resume', '--session-id', '--permission-mode', '--model', '--settings', '--append-system-prompt'].includes(args[i - 1]))
  if (own.length) next(own.join(' '))
  // Key by key, as the real one: an Esc stops its turn.
  let field = ''
  process.stdin.setRawMode?.(true)
  process.stdin.on('data', (data) => {
    if (data.toString() === '\x1b') return stop()
    for (const c of data.toString()) {
      if (c === '\x03') process.exit(0)
      else if (c === '\r' || c === '\n') {
        process.stdout.write('\r\n')
        if (field.trim()) next(field.trim())
        field = ''
      } else if (c === '\x7f' || c === '\b') field = field.slice(0, -1)
      else if (c >= ' ') { field += c; process.stdout.write(c) }
    }
  })
  process.stdin.on('end', () => process.exit(0))
}
