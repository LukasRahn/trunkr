#!/usr/bin/env node
// A made-up Codex and a made-up OpenCode for run.mjs (`others.mjs codex|opencode …`), as agent.mjs is a
// made-up Claude Code: in a chat they speak their protocols (`codex app-server`, `opencode acp`), in a
// terminal they show what they are at as the real ones do, Codex by its window title and its record,
// OpenCode by what Trunkr's plugin reports. Every word they hear goes into <home>/heard.jsonl. No model,
// no network, nothing is changed.
//
// What they do with a message goes by a word in it:
//   work    the turn runs until it ends with the app
//   push    asks for the user's leave to run a command (in a chat)
//   else    answers, and the turn is over; told of a restart too
import fs from 'node:fs'
import path from 'node:path'
import readline from 'node:readline'
import { randomUUID } from 'node:crypto'

const [who, ...args] = process.argv.slice(2)
const codex = who === 'codex'
if (args.includes('--version')) { console.log(codex ? 'codex-cli 0.174.0' : '1.19.6'); process.exit(0) }
const home = process.env.TRUNKR_TEST_HOME
const chat = args.includes(codex ? 'app-server' : 'acp')
const nap = (ms) => new Promise((go) => setTimeout(go, ms))
const mark = '[Trunkr restarted]'

// ---- what it keeps --------------------------------------------------------------------------------

let session = null
const note = (what) => fs.appendFileSync(path.join(home, 'heard.jsonl'),
  JSON.stringify({ at: Date.now(), pid: process.pid, how: chat ? 'chat' : 'terminal', session, ...what }) + '\n')
const talk = () => path.join(home, `talk-${session}.json`)
const past = () => { try { return JSON.parse(fs.readFileSync(talk(), 'utf8')) } catch { return [] } }

/** Codex' record of the conversation, a row more. */
function row(type, payload) {
  if (!codex) return
  const now = new Date().toISOString(), [date] = now.split('T')
  const root = path.join(process.env.CODEX_HOME ?? path.join(home, '.codex'), 'sessions')
  const day = path.join(root, ...date.split('-'))
  fs.mkdirSync(day, { recursive: true })
  fs.appendFileSync(path.join(day, `rollout-${date}T00-00-00-${session}.jsonl`), JSON.stringify({ timestamp: now, type, payload }) + '\n')
}
function begins(id) {
  session = id ?? (codex ? randomUUID() : `ses_${randomUUID().replaceAll('-', '').slice(0, 24)}`)
  if (!id) row('session_meta', { id: session, cwd: process.cwd(), source: 'cli' })
  note({ starts: id ? 'again' : 'new' })
}
function hears(text) {
  note({ text })
  fs.writeFileSync(talk(), JSON.stringify([...past(), { text, at: Date.now() }]))
  row('event_msg', { type: 'task_started' })
  row('event_msg', { type: 'user_message', message: text })
}
const over = () => row('event_msg', { type: 'task_complete' })
const goesOn = (text) => !text.startsWith(mark) && /\bwork\b/.test(text)
const answer = (text) => (text.startsWith(mark) ? 'I looked: two of three were done. Now the third is too.' : `Done: ${text.slice(0, 60)}`)

// ---- in a terminal --------------------------------------------------------------------------------

function terminal() {
  const at = codex ? args.indexOf('resume') : args.indexOf('--session')
  begins(at >= 0 ? args[at + 1] : undefined)
  const first = codex ? args.slice(at + (at >= 0 ? 2 : 0)).find((a, i, all) => !a.startsWith('-') && !all[i - 1]?.startsWith('-')) : args[args.indexOf('--prompt') + 1 || -1]
  const shop = path.basename(process.cwd())
  let turns = null
  const shows = (works) => {
    clearInterval(turns)
    if (!codex) {
      const [k, label] = works ? ['thinking', 'Thinking'] : ['ready', 'Ready']
      return process.stdout.write(`\x1b]777;trunkr;${JSON.stringify({ agent: 'opencode', sid: session, k, label })}\x07`)
    }
    let n = 0
    const title = () => process.stdout.write(`\x1b]0;${works ? `${'⠋⠙⠹⠸'[n++ % 4]} ` : ''}${shop}\x07`)
    title()
    if (works) turns = setInterval(title, 125)
  }
  const turn = async (text) => {
    hears(text)
    shows(true)
    if (goesOn(text)) return console.log('\nI begin.')
    await nap(1500)
    console.log(`\n${answer(text)}`)
    over()
    shows(false)
    process.stdout.write('\n> ')
  }
  console.log(`A made-up ${codex ? 'Codex' : 'OpenCode'} in ${process.cwd()}\n`)
  shows(false)
  process.stdout.write('> ')
  if (first) turn(first)
  return (line) => { if (line.trim()) turn(line.trim()) }
}

// ---- in a chat ------------------------------------------------------------------------------------

const out = (m) => process.stdout.write(JSON.stringify(codex ? m : { jsonrpc: '2.0', ...m }) + '\n')
let asked = 100
const waits = new Map()
/** Asks the user, and says what they answered. */
const asks = (method, params) => new Promise((go) => { waits.set(++asked, go); out({ id: asked, method, params }) })

function appServer() {
  const seconds = (at) => Math.floor(at / 1000)
  const said = (id, text, clientId) => ({ type: 'userMessage', id, clientId, content: [{ type: 'text', text }] })
  const thread = (id) => {
    begins(id)
    const turns = past().map(({ text, at }, n) => ({ id: `turn-${n}`, status: 'interrupted', startedAt: seconds(at), completedAt: seconds(at) + 1, items: [said(`said-${n}`, text)] }))
    return { thread: { id: session, turns, preview: past()[0]?.text ?? '' }, cwd: process.cwd(), model: 'gpt-5.5', reasoningEffort: 'medium', approvalPolicy: 'on-request', sandbox: { type: 'workspaceWrite' } }
  }
  const turn = async (id, p) => {
    const text = p.input.filter((i) => i.type === 'text').map((i) => i.text).join(' ')
    const threadId = session, turn = { id: `turn-${Date.now()}`, items: [], status: 'inProgress' }
    hears(text)
    out({ id, result: { turn } })
    out({ method: 'turn/started', params: { threadId, turn } })
    const item = (it, end) => out({ method: `item/${end ? 'completed' : 'started'}`, params: { threadId, turnId: turn.id, item: it } })
    item(said(`said-${Date.now()}`, text, p.clientUserMessageId), true)
    if (goesOn(text)) return item({ type: 'agentMessage', id: `text-${Date.now()}`, text: 'I begin with the cart.' }, true)
    if (!text.startsWith(mark) && /\bpush\b/.test(text)) {
      const call = `call-${Date.now()}`
      row('response_item', { type: 'function_call', name: 'exec_command', call_id: call, arguments: JSON.stringify({ cmd: 'git push origin main' }) })
      await asks('item/commandExecution/requestApproval', { kind: 'command', threadId, turnId: turn.id, itemId: call, command: 'git push origin main', availableDecisions: ['accept', 'cancel'] })
    } else await nap(1200)
    item({ type: 'agentMessage', id: `text-${Date.now()}`, text: answer(text) }, true)
    over()
    out({ method: 'turn/completed', params: { threadId, turn: { ...turn, status: 'completed' } } })
  }
  return ({ id, method, params: p = {} }) => {
    if (method === 'thread/start') return out({ id, result: thread() })
    if (method === 'thread/resume') return out({ id, result: thread(p.threadId) })
    if (method === 'turn/start') return turn(id, p)
    if (id !== undefined) out({ id, result: { 'model/list': { data: [] }, 'account/read': { account: { type: 'chatgpt' }, requiresOpenaiAuth: true } }[method] ?? {} })
  }
}

function acp() {
  const says = (sessionUpdate, text, messageId) => out({ method: 'session/update', params: { sessionId: session, update: { sessionUpdate, messageId, content: { type: 'text', text } } } })
  const turn = async (id, p) => {
    const text = p.prompt.filter((c) => c.type === 'text').map((c) => c.text)[0]
    hears(text)
    if (goesOn(text)) return says('agent_message_chunk', 'I begin with the cart.', `msg-${Date.now()}`)
    if (!text.startsWith(mark) && /\bpush\b/.test(text)) {
      const toolCall = { toolCallId: `call-${Date.now()}`, title: 'git push origin main', kind: 'execute', status: 'pending', rawInput: { command: 'git push origin main' } }
      const options = [{ optionId: 'once', kind: 'allow_once', name: 'Allow once' }, { optionId: 'reject', kind: 'reject_once', name: 'Reject' }]
      await asks('session/request_permission', { sessionId: session, toolCall, options })
    } else await nap(1200)
    says('agent_message_chunk', answer(text), `msg-${Date.now()}`)
    out({ id, result: { stopReason: 'end_turn' } })
  }
  return ({ id, method, params: p }) => {
    if (method === 'initialize') return out({ id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true }, authMethods: [] } })
    if (method === 'session/new') { begins(); return out({ id, result: { sessionId: session } }) }
    if (method === 'session/load') {
      begins(p.sessionId)
      past().forEach(({ text }, n) => says('user_message_chunk', text, `said-${n}`))
      return out({ id, result: {} })
    }
    if (method === 'session/prompt') return turn(id, p)
    if (id !== undefined) out({ id, result: {} })
  }
}

const lines = readline.createInterface({ input: process.stdin })
if (chat) {
  const serve = codex ? appServer() : acp()
  lines.on('line', (line) => {
    const m = JSON.parse(line)
    m.method ? serve(m) : waits.get(m.id)?.(m.result)
  })
} else if (!args[0] || args[0].startsWith('-') || args[0] === 'resume') lines.on('line', terminal())
else process.exit(0)
lines.on('close', () => process.exit(0))
