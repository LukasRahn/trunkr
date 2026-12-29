// Trunkr Pulse for OpenCode (#283): the status of an OpenCode session in its Trunkr pane.
//
// Trunkr puts this file in a folder of its own and points `OPENCODE_CONFIG_DIR` at that folder,
// only in the environment of its panes, so OpenCode loads it there and nowhere else. Nothing of
// the user's OpenCode config is touched. It writes the same private line as the Claude Code hook,
// `ESC ] 777 ; trunkr ; <json> BEL`, straight onto OpenCode's own terminal (in the TUI that is
// the pane's pty), with `agent: "opencode"`. Only when that terminal is a TTY and the pane set
// `TRUNKR_PANE_ID`: piped (`opencode run | …`), the line would end up in the output.
//
// The app was called Manifold, and a pane from then can run on in this one: it has only the former
// variable, and gets the former line, which both apps read. Unless the former plugin still lies
// beside this one: OpenCode loads both, and that one answers there.
//
// A pane on one of Trunkr's OpenCode accounts has the account's folder as `XDG_DATA_HOME` and the
// shared database as `OPENCODE_DB`. Both are for OpenCode alone: a shell it starts gets back what
// the pane had before (`TRUNKR_XDG_DATA_HOME`), as other programs keep their data there too.
//
// Its lines name the conversation the pane is in (`sid`), so a restart of Trunkr goes on with it,
// and what OpenCode calls it (`title`), which names the pane. They say when the account's plan is
// used up: `limit`, with the provider that said so and the time of the next try (`until`). A turn
// that broke off ends with `failed`.
//
// OpenCode loads every exported function of a plugin file as a plugin: export nothing else.

import { existsSync } from 'node:fs'

const LABELS = {
  shell: 'Shell', editing: 'Editing', reading: 'Reading', subagent: 'Subagent',
  web: 'Searching', planning: 'Planning', skill: 'Skill', thinking: 'Thinking', tool: 'Working',
  done: 'Done', input: 'Needs input', ready: 'Ready', idle: 'Idle'
}

// OpenCode asks for a permission even where it answers for the user a moment later (`--auto`): one
// is said only once it has stood this long.
const HOLD_MS = 500

// OpenCode's tool -> the hook's state key
function keyForTool(tool) {
  switch (tool) {
    case 'bash': return 'shell'
    case 'edit': case 'write': case 'patch': case 'multiedit': case 'apply_patch': return 'editing'
    case 'read': case 'glob': case 'grep': case 'list': return 'reading'
    case 'task': return 'subagent'
    case 'webfetch': case 'websearch': case 'codesearch': return 'web'
    case 'todowrite': case 'todoread': return 'planning'
    case 'skill': return 'skill'
    default: return 'tool'
  }
}

function basename(p) {
  if (typeof p !== 'string' || !p) return ''
  return p.split(/[\\/]/).pop() || ''
}

function truncate(s, n) {
  s = String(s == null ? '' : s).replace(/\s+/g, ' ').trim()
  return s.length > n ? s.slice(0, n - 1) + '…' : s
}

// A short detail for the tool, as the Claude Code hook gives one.
function detailFor(tool, args) {
  if (!args || typeof args !== 'object') return ''
  switch (tool) {
    case 'bash': return truncate(args.command, 160)
    case 'edit': case 'write': case 'read': case 'multiedit': return basename(args.filePath)
    case 'task': return truncate(args.description || args.subagent_type, 80)
    case 'websearch': case 'codesearch': return truncate(args.query, 80)
    case 'webfetch': try { return new URL(args.url).host } catch { return '' }
    default: return ''
  }
}

// What the shells of an OpenCode with `env` get in place of an account's variables; nothing for one
// that runs on no account. An empty value counts as unset.
function shellEnv(env) {
  const account = /[\\/]opencode-accounts[\\/]/.test((env && env.XDG_DATA_HOME) || '')
  return account ? { XDG_DATA_HOME: env.TRUNKR_XDG_DATA_HOME || '', OPENCODE_DB: '' } : {}
}

// What a retry says of a plan that is used up; nothing for any other one. Only some providers give
// a reason, and a text of theirs is not one.
function limitOf(status) {
  const action = status.action || {}
  if (action.reason !== 'account_rate_limit' && action.reason !== 'free_tier_limit') return undefined
  const limit = { limit: true }
  if (typeof status.next === 'number') limit.until = status.next
  if (typeof action.provider === 'string') limit.provider = action.provider
  return limit
}

// The hooks for one OpenCode process, writing to `out` (its stdout) with `env` (its environment);
// `proc` (the process) says when it exits, `formerBeside` whether the former plugin runs too.
// `kept`: the conversation (`main`) that the hooks of the same process before these were in.
function pulseHooks(env, out, proc, formerBeside, kept = {}) {
  // As in the Claude Code hook: this app takes the former variables out of its own panes, so a pane
  // that has them is not one of them.
  const former = !!(env && env.MANIFOLD_PANE_ID)
  const pane = former ? !formerBeside : !!(env && env.TRUNKR_PANE_ID)
  const live = !!(pane && out && out.isTTY)
  const start = former ? '\x1b]777;manifold;' : '\x1b]777;trunkr;'
  // Sessions a subagent runs in: their status is not the pane's (their idle is not the turn's end).
  // Each with the session that started it.
  const children = new Map()
  // Sessions whose turn runs: the end of one is reported once, though OpenCode says it twice
  // (`session.status` idle and `session.idle`).
  const busy = new Set()
  const aborted = new Set()
  const failed = new Set()
  // Sessions whose plan is used up: OpenCode tries again and again, and is `busy` for a moment each
  // time, which is no work before an answer comes.
  const limited = new Set()
  // What OpenCode has asked and the user has not answered, by the request's id. The turn waits
  // until the last one is settled, whatever runs beside it.
  const asks = new Map()
  // The conversation the pane is in: the one whose turn began last, never a subagent's.
  let main = kept.main || ''
  let last = ''
  // OpenCode is done with these hooks: a turn it breaks off for that says nothing more.
  let over = false
  // What OpenCode calls its sessions, and the state said last: a title that comes later is told
  // with that one again.
  const titles = new Map()
  let said = null

  function send(k, extra) {
    if (!live || over) return
    if (k !== 'input' && waiting().length) return
    said = [k, extra]
    const state = Object.assign({ k, label: LABELS[k] || k, agent: 'opencode' }, extra || {})
    if (main) state.sid = main
    if (titles.has(main)) state.title = titles.get(main)
    const line = JSON.stringify(state)
    if (line === last) return
    last = line
    try { out.write(start + line + '\x07') } catch { /* a closed terminal */ }
  }

  function onEvent(event) {
    if (!event || typeof event !== 'object') return
    const p = event.properties || {}
    const sid = typeof p.sessionID === 'string' ? p.sessionID : ''
    switch (event.type) {
      case 'session.created': case 'session.updated': {
        const info = p.info || {}
        if (typeof info.id !== 'string') return
        if (info.parentID) children.set(info.id, info.parentID)
        else named(info.id, info.title)
        return
      }
      case 'session.error':
        if (sid && p.error) (p.error.name === 'MessageAbortedError' ? aborted : failed).add(sid)
        return
      // A subagent's question blocks the pane's turn as well: it is the pane's.
      case 'permission.asked': case 'permission.updated': return asked(sid, p.id, true)
      case 'question.asked': return asked(sid, p.id, false)
      case 'permission.replied': case 'question.replied': case 'question.rejected': {
        const id = p.requestID || p.permissionID
        return settled((ask, of) => (id ? of === id : ask.sid === sid))
      }
    }
    if (children.has(sid)) {
      // It ended with its questions open: nobody can answer them any more.
      const ended = event.type === 'session.idle' ||
        (event.type === 'session.status' && p.status && p.status.type === 'idle')
      if (ended) settled((ask) => ask.sid === sid)
      return
    }
    switch (event.type) {
      case 'session.status': {
        const type = p.status && p.status.type
        if (type === 'busy') {
          if (!limited.has(sid)) working(sid, 'thinking')
        } else if (type === 'retry') {
          const limit = limitOf(p.status)
          working(sid, 'thinking', Object.assign({ label: 'Retrying' }, limit))
          if (limit) limited.add(sid)
        } else if (type === 'idle') turnEnded(sid)
        return
      }
      case 'message.part.updated': {
        const of = sid || (p.part && p.part.sessionID)
        if (p.part && p.part.type === 'step-start' && limited.has(of)) working(of, 'thinking')
        return
      }
      case 'session.idle': return turnEnded(sid)
    }
  }

  // Session `sid` is called `title`. Until OpenCode has one it is "New session - <time>".
  function named(sid, title) {
    if (typeof title !== 'string' || /^New session - \d{4}-\d\d-\d\dT/.test(title)) return
    const short = truncate(title, 160)
    if (!short || titles.get(sid) === short) return
    titles.set(sid, short)
    if (sid === main && said) send(said[0], said[1])
  }

  // The turn of session `sid` runs.
  function runs(sid) {
    if (sid && !busy.has(sid)) main = kept.main = sid
    if (!busy.has(sid)) failed.delete(sid)
    busy.add(sid)
    limited.delete(sid)
  }

  function working(sid, k, extra) {
    runs(sid)
    send(k, extra)
  }

  // A step of the pane's turn; a subagent's leaves the turn's end to its parent session.
  function step(sid, k, extra) {
    if (children.has(sid)) send(k, extra)
    else working(sid, k, extra)
  }

  // The asks the pane shows: all but a permission that may still answer itself.
  function waiting() {
    return [...asks.values()].filter((ask) => ask.shown)
  }

  function sayWaiting() {
    send('input', waiting().some((ask) => ask.approval) ? { needsApproval: true } : undefined)
  }

  // OpenCode asks the user something in session `sid`: a permission (`approval`) or a question.
  function asked(sid, id, approval) {
    if (!children.has(sid)) runs(sid)
    const key = id || sid
    if (asks.has(key)) return
    const ask = { sid, approval, shown: !approval }
    asks.set(key, ask)
    if (ask.shown) return sayWaiting()
    ask.hold = setTimeout(() => {
      ask.shown = true
      sayWaiting()
    }, HOLD_MS)
    // It keeps no process alive.
    if (ask.hold && ask.hold.unref) ask.hold.unref()
  }

  // Lets go of the asks that `are`; whether the pane showed one of them.
  function drop(are) {
    let shown = false
    for (const [id, ask] of [...asks]) {
      if (!are(ask, id)) continue
      clearTimeout(ask.hold)
      asks.delete(id)
      shown = shown || ask.shown
    }
    return shown
  }

  // The asks that `are` are answered or gone: the turn goes on once no other one waits.
  function settled(are) {
    if (!drop(are)) return
    if (waiting().length) sayWaiting()
    else send('thinking')
  }

  // The session whose turn `sid` works for: its own, or for a subagent the one above it all.
  function turnOf(sid) {
    for (let up = 0; children.has(sid) && up < 32; up++) sid = children.get(sid)
    return sid
  }

  // Idle after the user stopped the turn is back at the prompt, not a finished turn.
  function turnEnded(sid) {
    if (!busy.delete(sid)) return
    drop((ask) => turnOf(ask.sid) === sid)
    limited.delete(sid)
    const broke = failed.delete(sid)
    if (aborted.delete(sid)) send('ready')
    else send('done', broke ? { failed: true } : undefined)
  }

  // OpenCode quits: the pane is free for the next agent (Codex is read off the title only in a
  // pane no other agent holds), and its conversation does not come back by itself. A killed OpenCode
  // says nothing. It tells of its quit through `dispose`: plugins run in a worker, which hears of no
  // exit (1.18.32). It calls that before it loads its plugins anew too (a new provider); the first
  // word of the next hooks is then that the conversation goes on.
  function end() {
    drop(() => true)
    send('idle')
    over = true
  }

  send('ready')
  if (proc && typeof proc.on === 'function') proc.on('exit', end)
  return {
    dispose: async () => end(),
    event: async ({ event }) => onEvent(event),
    'shell.env': async (input, output) => {
      if (output && output.env) Object.assign(output.env, shellEnv(env))
    },
    'tool.execute.before': async (input, output) => {
      const tool = input && typeof input.tool === 'string' ? input.tool : ''
      const sid = input && typeof input.sessionID === 'string' ? input.sessionID : ''
      const detail = detailFor(tool, output && output.args)
      // A subagent's tools show too: the pane's turn runs while they do.
      step(sid, keyForTool(tool), detail ? { detail } : undefined)
    }
  }
}

function formerPluginBeside() {
  try { return existsSync(new URL('./manifold-pulse.js', import.meta.url)) } catch { return false }
}

const kept = {}

export const TrunkrPulse = async () =>
  pulseHooks(process.env, process.stdout, process, formerPluginBeside(), kept)

// For the tests: a property, not an export (see above).
TrunkrPulse.pulseHooks = pulseHooks
