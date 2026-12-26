#!/usr/bin/env node
/*
 * Trunkr Pulse — Claude Code hook.
 *
 * Reports the running agent's state back to Trunkr by writing a private OSC 777 line into the
 * pane's terminal (via the hook's `terminalSequence` output, which Claude Code writes to the PTY).
 * Trunkr parses `ESC ] 777 ; trunkr ; <json> BEL` per pane.
 *
 * Bundled with Trunkr and registered into Claude Code's settings.json when the user enables
 * "Trunkr Pulse" in Settings. Invoked as: node hook.cjs <event>
 *
 * Invariants: must NEVER crash, block, or print to stderr (Claude Code runs it on every tool call).
 * Emits nothing unless TRUNKR_PANE_ID is set, so it's a no-op outside Trunkr (PANE below: or the
 * same variable under the app's former name).
 *
 * CommonJS + zero dependencies on purpose: maximally portable and directly `require`-able by the
 * unit test (which exercises the pure helpers below).
 */
'use strict'
const fs = require('fs')
const os = require('os')
const path = require('path')

const BASE = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude')
const DIR = path.join(BASE, 'trunkr-pulse')

// --- The app's former name -------------------------------------------------------------------------
// The app was called Manifold. That one may be installed beside this one, with a hook of its own in
// the same settings.json, and a shell it started may run on in this one. Claude Code then runs both
// hooks at every event, and only one of them may answer:
//  - A pane of this app has only the TRUNKR_ variables, so the former hook is silent there.
//  - A pane with the former variables is the former app's, or was kept running from it. This app takes
//    them out of the panes it starts (pane_env), so where both sets are there, the former app was
//    started from one of our panes, and its own count. There the former hook answers, and this one
//    only where Claude Code does not run that one, with the former line, which both apps read.
const OLD_DIR = 'manifold-pulse'

function paneFrom(env) {
  if (env.MANIFOLD_PANE_ID) {
    return {
      id: env.MANIFOLD_PANE_ID,
      former: true,
      usage: !!env.MANIFOLD_USAGE,
      mentions: !!env.MANIFOLD_FILE_MENTIONS,
      queue: env.MANIFOLD_QUEUE_DIR || ''
    }
  }
  return {
    id: env.TRUNKR_PANE_ID || '',
    former: false,
    usage: !!env.TRUNKR_USAGE,
    mentions: !!env.TRUNKR_FILE_MENTIONS,
    queue: env.TRUNKR_QUEUE_DIR || ''
  }
}
const PANE = paneFrom(process.env)

// Whether Claude Code runs the former hook as well: a hook command names its folder.
function formerHookRuns() {
  try {
    const text = fs.readFileSync(path.join(BASE, 'settings.json'), 'utf8').replace(/^\uFEFF/, '')
    return JSON.stringify(JSON.parse(text).hooks || {}).includes(OLD_DIR)
  } catch { return false }
}

// --- Plan-usage readout (Week/5h %) for the pane's Claude account ---------------------------------
// The hook NEVER fetches inline (it must never block Claude). Instead each invocation
// reads a small cache file (microseconds) and attaches the last-known usage to the OSC line; at turn
// boundaries, if the cache is stale, it spawns a DETACHED, unref'd worker (`node hook.cjs
// usage-refresh`) that does the HTTPS GET and writes the cache for next time. Per-account for free:
// BASE follows CLAUDE_CONFIG_DIR, which login accounts set (resolveAccountEnv).
const USAGE_CACHE = path.join(DIR, 'usage-cache.json')
// The former hook's, about the same account (readCache takes the newer one).
const OLD_USAGE_CACHE = path.join(BASE, OLD_DIR, 'usage-cache.json')
const USAGE_LOCK = path.join(DIR, 'usage-refresh.lock')
// `cedar_ember=1` adds the limit resets the account holds (#679), as Claude Code reads them. Not its
// `skip_spend=1`: that would leave out the `extra_usage` the cards show.
const USAGE_URL = 'https://api.anthropic.com/api/oauth/usage?cedar_ember=1'
const USAGE_TTL_MS = 60 * 1000        // refresh at most once per minute
const USAGE_SHOW_MS = 15 * 60 * 1000  // stop showing a reading older than this
const USAGE_LOCK_MS = 20 * 1000       // dedupe concurrent refreshers

function readJsonFile(file) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8')) } catch { return null }
}

// The OAuth access token for THIS pane's account, or '' if none/unusable. API-key panes bill
// off-plan (no subscription usage), and an expired token would only 401 — skip both.
function oauthToken() {
  if (process.env.ANTHROPIC_API_KEY) return ''
  const cred = readJsonFile(path.join(BASE, '.credentials.json'))
  const o = cred && cred.claudeAiOauth
  if (!o || typeof o.accessToken !== 'string' || !o.accessToken) return ''
  if (typeof o.expiresAt === 'number' && o.expiresAt <= Date.now()) return ''
  return o.accessToken
}

// One rate-limit bucket from the usage endpoint → a clamped integer percent (or null).
function pctOf(bucket) {
  const u = bucket && typeof bucket.utilization === 'number' ? bucket.utilization : null
  if (u === null || !Number.isFinite(u)) return null
  return Math.max(0, Math.min(100, Math.round(u)))
}

// Every limit the endpoint reports, with its reset time (#1204) — for Trunkr's account cards in
// Settings. Anthropic adds and renames buckets (seven_day_opus, seven_day_sonnet, extra_usage …),
// so this keeps whatever top-level object carries a numeric `utilization`, in response order,
// instead of a fixed list. The key charset and the caps bound what a hostile or broken response can
// put on disk; a key or a reset time outside them is dropped, never repaired. Pure, never throws.
const LIMIT_KEY_RE = /^[a-z0-9_]{1,40}$/
const LIMIT_MAX = 12
function limitsFrom(body) {
  const out = []
  if (!body || typeof body !== 'object' || Array.isArray(body)) return out
  for (const k of Object.keys(body)) {
    if (out.length >= LIMIT_MAX) break
    const b = body[k]
    if (!LIMIT_KEY_RE.test(k) || !b || typeof b !== 'object' || Array.isArray(b)) continue
    const u = pctOf(b)
    if (u === null) continue
    const r = typeof b.resets_at === 'string' && b.resets_at.length <= 64 ? b.resets_at : null
    out.push({ k: k, u: u, r: r })
  }
  return out
}

// The limit resets the account can still use (#679), from the endpoint's `cedar_ember` block: per
// grant how many are left (`n`) and when they end (`e`, null for no end), counted as Claude Code
// counts them (eligible, resets left, not paused, not ended; an end that does not parse is none).
// Bounded as `lim` is; `e` in ISO form, the only one the app reads. Using one is the user's click on
// claude.ai, never ours. Pure, never throws.
const GRANT_MAX = 8
function resetsFrom(block, now) {
  const out = []
  if (!block || typeof block !== 'object' || block.eligible !== true || !Array.isArray(block.grants)) return out
  for (const g of block.grants) {
    if (out.length >= GRANT_MAX) break
    if (!g || typeof g !== 'object' || g.paused === true) continue
    const n = g.resets_left
    if (!Number.isInteger(n) || n < 1 || n > 1000) continue
    const end = typeof g.ends_at === 'string' && g.ends_at.length <= 64 ? Date.parse(g.ends_at) : NaN
    if (end <= now) continue
    out.push({ n: n, e: Number.isFinite(end) ? new Date(end).toISOString() : null })
  }
  return out
}

// What refreshUsage writes to the cache. `wk`/`s5`/`at` are unchanged from before #1204 — the pane
// header (readUsage below) and the Usage page read exactly those; `lim` and `rs` ride alongside. Pure.
function usageCacheFrom(body, now) {
  const j = body && typeof body === 'object' ? body : {}
  return { wk: pctOf(j.seven_day), s5: pctOf(j.five_hour), at: now, lim: limitsFrom(j), rs: resetsFrom(j.cedar_ember, now) }
}

// The cache refreshUsage writes, or null for an answer with no limit in it (`{}`, `{"error": …}`,
// `[]`, #739): the app reads such a cache as no reading, so writing it would drop the last one
// and hold off the next try until it goes stale. Pure.
function usageCacheToWrite(body, now) {
  const c = usageCacheFrom(body, now)
  return c.lim.length ? c : null
}

// The account's last reading, whichever hook took it; null for none.
function readCache() {
  const [own, former] = [USAGE_CACHE, OLD_USAGE_CACHE].map(readJsonFile)
    .map((c) => (c && typeof c.at === 'number' ? c : null))
  return own && former ? (former.at > own.at ? former : own) : own || former
}

// Last-known usage to attach to the OSC line, or null if absent / too old to trust. Gated on
// TRUNKR_USAGE (Trunkr sets it per-pane only when the Pulse "account usage" sub-flag is on).
function readUsage() {
  if (!PANE.usage) return null
  const c = readCache()
  if (!c || Date.now() - c.at > USAGE_SHOW_MS) return null
  const out = {}
  if (typeof c.wk === 'number') out.wk = c.wk
  if (typeof c.s5 === 'number') out.s5 = c.s5
  return out
}

function lockFresh() {
  try { return Date.now() - fs.statSync(USAGE_LOCK).mtimeMs < USAGE_LOCK_MS } catch { return false }
}

// At a turn boundary, if the cache is stale and no refresher is already in flight, kick off the
// detached worker. Best-effort throughout — usage must never affect Pulse or Claude.
function maybeRefreshUsage(event) {
  if (!PANE.usage) return
  if (event !== 'start' && event !== 'prompt' && event !== 'stop') return
  const c = readCache()
  if (c && Date.now() - c.at < USAGE_TTL_MS) return
  if (lockFresh() || !oauthToken()) return
  try {
    fs.mkdirSync(DIR, { recursive: true })
    fs.writeFileSync(USAGE_LOCK, String(Date.now()))
    const child = require('child_process').spawn(process.execPath, [__filename, 'usage-refresh'], {
      detached: true, stdio: 'ignore'
    })
    // spawn() reports EACCES/EAGAIN/EMFILE/ENFILE/ENOENT as an 'error' event on the next tick, not as a
    // throw, so the catch below never sees it; unheard, it would crash the hook (#273).
    child.on('error', () => {})
    child.unref()
  } catch { /* ignore — usage is best-effort */ }
}

// The detached worker body: GET the usage endpoint and write the cache. Async — the caller must NOT
// process.exit() before this settles (see the require.main block). Never throws.
function refreshUsage() {
  const token = oauthToken()
  if (!token) return
  const req = require('https').request(USAGE_URL, {
    method: 'GET',
    timeout: 5000,
    headers: {
      authorization: 'Bearer ' + token,
      'anthropic-beta': 'oauth-2025-04-20',
      'anthropic-version': '2023-06-01',
      accept: 'application/json',
      'user-agent': 'trunkr-pulse'
    }
  }, (res) => {
    let body = ''
    res.setEncoding('utf8')
    res.on('data', (d) => { body += d; if (body.length > 100000) { try { req.destroy() } catch { /* */ } } })
    res.on('error', () => { /* connection died mid-body — cache simply doesn't refresh this time */ })
    res.on('end', () => {
      if (res.statusCode !== 200) return
      const j = (() => { try { return JSON.parse(body) } catch { return null } })()
      const cache = j ? usageCacheToWrite(j, Date.now()) : null
      if (!cache) return
      try {
        fs.mkdirSync(DIR, { recursive: true })
        fs.writeFileSync(USAGE_CACHE, JSON.stringify(cache))
      } catch { /* ignore */ }
    })
  })
  req.on('error', () => { /* offline / DNS / TLS — keep the last-known cache */ })
  req.on('timeout', () => { try { req.destroy() } catch { /* */ } })
  req.end()
}

const LABELS = {
  shell: 'Shell', editing: 'Editing', reading: 'Reading', subagent: 'Subagent',
  web: 'Searching', planning: 'Planning', skill: 'Skill', mcp: 'MCP', thinking: 'Thinking',
  tool: 'Working', compacting: 'Compacting', done: 'Done', input: 'Needs input',
  ready: 'Ready', idle: 'Idle'
}

// tool_name -> state key
function keyForTool(toolName) {
  if (/^mcp__/.test(toolName)) return 'mcp'
  switch (toolName) {
    case 'Bash': return 'shell'
    case 'Edit': case 'Write': case 'MultiEdit': case 'NotebookEdit': return 'editing'
    case 'Read': case 'NotebookRead': return 'reading'
    case 'Agent': case 'Task': return 'subagent' // Agent: Claude Code's name for it now (#458)
    case 'WebSearch': case 'WebFetch': return 'web'
    case 'TodoWrite': return 'planning'
    case 'Skill': return 'skill'
    case 'AskUserQuestion': return 'input'
    default: return 'tool'
  }
}

// event (+ tool for 'pre') -> state key
function keyForEvent(event, toolName) {
  switch (event) {
    case 'pre': return keyForTool(toolName)
    case 'post': return 'thinking'
    case 'prompt': return 'thinking'
    case 'stop': return 'done'
    case 'notify': return 'input'
    case 'compact': return 'compacting'
    case 'start': return 'ready'
    case 'end': return 'idle'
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

// A short human detail for the current tool (file name, command, query …). The caps only bound
// the OSC payload: the header cuts what does not fit, so a wide pane shows more of it.
function deriveDetail(toolName, input) {
  if (!input || typeof input !== 'object') return ''
  if (/^mcp__/.test(toolName)) return ''
  switch (toolName) {
    case 'Bash': return truncate(input.command, 160)
    case 'Edit': case 'Write': case 'MultiEdit': case 'NotebookEdit':
    case 'Read': case 'NotebookRead': return basename(input.file_path || input.notebook_path)
    case 'Agent': case 'Task': return truncate(input.subagent_type || input.description, 80)
    case 'WebSearch': return truncate(input.query, 80)
    case 'WebFetch': try { return new URL(input.url).host } catch { return '' }
    default: return ''
  }
}

// Pull @-mention file paths out of a submitted prompt. Rejects emails (an `@` glued to a preceding
// word char), path traversal, and empties; trims trailing prose punctuation; dedupes; caps at 20.
// A bare @decorator that happens to name no real file is filtered later (the panel only marks paths
// that exist in the tree). Pure + guarded — never throws.
const MAX_MENTION_LEN = 300 // cap each mention's length — state.files entries are otherwise unbounded

function extractMentions(promptText) {
  if (typeof promptText !== 'string' || !promptText) return []
  const out = []
  const seen = new Set()
  const re = /(^|[^\w@/])@([A-Za-z0-9._\-/\\]+)/g // '\' too: Windows @-picker paths use backslashes
  for (let m = re.exec(promptText); m !== null; m = re.exec(promptText)) {
    let p = m[2].replace(/\\/g, '/')           // normalize Windows backslash separators to '/'
    p = p.replace(/[.,;:!?)\]]+$/, '')         // trim trailing punctuation abutting the mention
    if (p.endsWith('/')) p = p.slice(0, -1)    // @src/ -> src (folder mention)
    if (!p || p.indexOf('..') !== -1) continue // reject empties + traversal
    if (p.length > MAX_MENTION_LEN) p = p.slice(0, MAX_MENTION_LEN)
    if (seen.has(p)) continue
    seen.add(p)
    out.push(p)
    if (out.length >= 20) break
  }
  return out
}

const MODE_LABELS = {
  plan: 'PLAN', acceptEdits: 'AUTO-EDIT', bypassPermissions: 'BYPASS', default: ''
}

function resolveMode(payload) {
  const pm = typeof payload.permission_mode === 'string' ? payload.permission_mode : ''
  return MODE_LABELS[pm] || ''
}

function needsApprovalFrom(event, payload) {
  if (event !== 'notify') return false
  const nt = typeof payload.notification_type === 'string' ? payload.notification_type : ''
  const msg = (typeof payload.message === 'string' ? payload.message : '').toLowerCase()
  return nt === 'permission_prompt' || (!nt && msg.includes('permission'))
}

// The typed notifications that wait on the user; a permission prompt is approval
// (needsApprovalFrom). Every other type says nothing the user must answer (#418): 'idle_prompt'
// fires ~60s after a turn ends even while background work still runs (issue #124), and
// 'auth_success', 'elicitation_complete', 'agent_completed' and the like report what already
// happened. Those are dropped; the AskUserQuestion tool still maps to 'input' on its own.
const INPUT_NOTIFICATIONS = ['elicitation_dialog', 'elicitation_url_dialog', 'agent_needs_input', 'quota_auto_resume_stale']

// An untyped notification (an older Claude Code) is judged by its text, as before.
function isSilentNotification(payload) {
  const nt = typeof payload.notification_type === 'string' ? payload.notification_type : ''
  if (nt) return nt !== 'permission_prompt' && !INPUT_NOTIFICATIONS.includes(nt)
  const msg = (typeof payload.message === 'string' ? payload.message : '').toLowerCase()
  return msg.includes('waiting for your input')
}

// Build the PulsePayload object Trunkr parses. Pure — no I/O.
function deriveState(event, payload, extra) {
  extra = extra || {}
  const toolName = payload && typeof payload.tool_name === 'string' ? payload.tool_name : ''
  // A Stop with subagents still running is NOT Done — the main turn ended, but background
  // subagents outlive it (issue #124). Report a working 'subagent' state; the real Done comes
  // from the final Stop after the last SubagentStop brought the count to zero.
  const stillWorking = event === 'stop' && typeof extra.sub === 'number' && extra.sub > 0
  const k = stillWorking ? 'subagent' : keyForEvent(event, toolName)
  const out = { k: k, label: LABELS[k] || k }
  if (event === 'pre') {
    const d = deriveDetail(toolName, payload.tool_input)
    if (d) out.detail = d
  }
  const mode = resolveMode(payload)
  if (mode) out.mode = mode
  if (needsApprovalFrom(event, payload)) out.needsApproval = true
  if (typeof extra.sub === 'number' && extra.sub > 0) out.sub = extra.sub
  if (extra.dur) out.dur = extra.dur
  // The active model is only in the payload at SessionStart; report it once so Trunkr can show it.
  if (event === 'start' && typeof extra.model === 'string' && extra.model) out.model = extra.model
  // Claude Code's session_id (#721) — Trunkr's Usage page uses it to filter down to this pane's
  // session. Already run through safeId by the caller; deliberately NOT the sidOf() 'default'
  // fallback, which is a placeholder and matches no real session.
  if (typeof extra.sid === 'string' && extra.sid) out.sid = extra.sid
  // Claude Code's working folder, which follows its `cd` (#398): Trunkr offers to follow an agent
  // that moved to another repository. Not a subagent's, which can have a worktree of its own.
  if (payload && !payload.agent_id) {
    if (typeof payload.cwd === 'string' && payload.cwd) out.cwd = payload.cwd
    // The session itself goes into a worktree or out of one: its tab goes along at once.
    if (event === 'post' && /^(Enter|Exit)Worktree$/.test(toolName)) out.moves = true
  }
  return out
}

// The private OSC line Trunkr parses (ESC ] 777 ; trunkr ; <json> BEL).
function buildSequence(state) {
  return (PANE.former ? '\x1b]777;manifold;' : '\x1b]777;trunkr;') + JSON.stringify(state) + '\x07'
}

// ---- I/O helpers (guarded; a hook must never throw) ----
function readStdin() {
  // A manual/interactive invocation with no piped input would otherwise block forever on fd 0
  // (readFileSync doesn't throw on a TTY, it just waits for EOF) — violates the never-block
  // invariant. Same guard as knowledge/hook.cjs's readSource().
  if (process.stdin.isTTY) return {}
  try {
    const raw = fs.readFileSync(0, 'utf8')
    return raw ? JSON.parse(raw) : {}
  } catch { return {} }
}
// Reject an id containing a path separator or '..' before it's joined into a filesystem path — a
// hostile/non-CC caller could otherwise escape DIR (e.g. session_id "../.." -> ~/.claude itself).
// Claude Code's own session_id/agent_id are UUIDs, so this never fires in normal operation.
function safeId(id) {
  if (typeof id !== 'string' || !id) return ''
  return /[\\/]|\.\./.test(id) ? '' : id
}
function sidOf(payload) {
  return safeId(payload.session_id) || 'default'
}
function subDir(sid) { return path.join(DIR, 'subagents', sid) }
function turnFile(sid) { return path.join(DIR, 'turn-start-' + sid) }

// Since markers survive across Stop (a background subagent outlives the main turn — issue #124),
// a marker whose SubagentStop got lost (killed process, crashed session) must not suppress the
// Done notification forever: markers older than this are considered stale and pruned on read.
const SUB_MARKER_TTL_MS = 4 * 60 * 60 * 1000

function countSubagents(sid) {
  try {
    let n = 0
    for (const f of fs.readdirSync(subDir(sid))) {
      const p = path.join(subDir(sid), f)
      try {
        if (Date.now() - fs.statSync(p).mtimeMs > SUB_MARKER_TTL_MS) fs.rmSync(p, { force: true })
        else n++
      } catch { /* ignore this marker */ }
    }
    return n
  } catch { return 0 }
}
function addSubagent(sid, id) {
  try { fs.mkdirSync(subDir(sid), { recursive: true }); fs.writeFileSync(path.join(subDir(sid), safeId(id) || String(Date.now())), '') } catch { /* ignore */ }
}
function removeSubagent(sid, id, listed) {
  try {
    const safe = safeId(id)
    const file = path.join(subDir(sid), safe)
    if (safe && fs.existsSync(file)) { fs.rmSync(file, { force: true }); return }
    // A Claude Code that lists its tasks clears a lost marker at the Stop itself: an id without a
    // marker is an internal agent's (prompt suggestions, /btw), never a real subagent's (#418).
    if (safe && listed) return
    // No/unknown agent_id: drop the OLDEST marker instead. A missed match must never wedge the
    // count above zero — that would keep Stop reporting "still working" indefinitely (issue #124).
    let oldest = null
    let oldestT = Infinity
    for (const f of fs.readdirSync(subDir(sid))) {
      try {
        const t = fs.statSync(path.join(subDir(sid), f)).mtimeMs
        if (t < oldestT) { oldestT = t; oldest = f }
      } catch { /* ignore */ }
    }
    if (oldest) fs.rmSync(path.join(subDir(sid), oldest), { force: true })
  } catch { /* ignore */ }
}
// The background work a Stop lists as still running (Claude Code 2.1.319 sends it) that ends in a
// turn of its own: a subagent or a workflow, not a shell or a monitor that may run for good. null
// from an older Claude Code. It beats the markers, whose count an internal agent's SubagentStop
// (prompt suggestions, /btw: they fire no SubagentStart) can take from a real subagent (#418).
function runningAgents(payload) {
  if (!Array.isArray(payload.background_tasks)) return null
  const live = (t) => t && (t.status === 'running' || t.status === 'pending')
  return payload.background_tasks.filter((t) => live(t) && (t.type === 'subagent' || t.type === 'workflow')).length
}
function clearSubagents(sid) {
  for (const p of [subDir(sid), mainFile(sid)]) {
    try { fs.rmSync(p, { recursive: true, force: true }) } catch { /* ignore */ }
  }
}

// The main agent's last line: what a subagent's event repeats (#457). Never in the marker folder,
// whose file count is the subagent count.
function mainFile(sid) { return path.join(DIR, 'subagent-acts', sid + '.json') }

// Keeps `state`, the main agent's line, minus what only this event says. `ask`: it waits on the
// answer to its own question.
function keepMainState(sid, state, ask) {
  try {
    const kept = Object.assign({}, state)
    for (const f of ['files', 'wk', 's5', 'sub', 'failed', 'limit', 'moves']) delete kept[f]
    if (ask) kept.ask = true
    fs.mkdirSync(path.dirname(mainFile(sid)), { recursive: true })
    fs.writeFileSync(mainFile(sid), JSON.stringify(kept))
  } catch { /* ignore */ }
}
// ---- prompt queue (per-pane follow-up tasks) ----------------------------------------------------
// TRUNKR_QUEUE_DIR is this pane's OWN queue dir, resolved and guarded in main — the hook does no
// path math, so a hostile value can only point this at a directory main already vouched for.
// Unset (a pane spawned by an older build, or any Claude outside Trunkr) → the whole feature is
// inert. One file per prompt: taking the oldest is a readdir + unlink with no read-modify-write, so
// main appending while this pops can never lose an entry.
const QUEUE_ENTRY_RE = /^\d{10}-[a-z0-9]{6}\.txt$/

// Mirrors queue.rs: the hook runs OUTSIDE the build, under the plain `node` Claude Code spawns. The
// duplication is one regex and one sort.
function takeQueuedPrompt() {
  const dir = PANE.queue
  if (!dir) return null
  let names
  // By code unit, as queue.rs sorts. NOT localeCompare: locale-independent order is the whole point
  // of the padding.
  const byName = (a, b) => (a < b ? -1 : a > b ? 1 : 0)
  try {
    names = fs.readdirSync(dir).filter((n) => QUEUE_ENTRY_RE.test(n)).sort(byName)
  } catch { return null }
  for (const name of names) {
    const file = path.join(dir, name)
    let text
    try { text = fs.readFileSync(file, 'utf8') } catch { continue }
    // Unlink BEFORE returning: a prompt that is delivered but still on disk would be delivered again
    // on the next Stop, forever. Losing one to a failed unlink is bad; an infinite loop is worse.
    try { fs.unlinkSync(file) } catch { return null }
    if (text.trim()) return text
  }
  return null
}

// ---- the pane's own session ---------------------------------------------------------------------
// A `claude` that the agent starts (a tool's `claude -p`, a Stop hook, one in the background)
// inherits this folder and runs this same hook. The app keeps the id of the session its pane is in
// beside the queue (queue.rs), and only that one takes a prompt or says that the session began or
// ended. No file: the app has not heard of a session yet, or is one that writes none.
const SESSION_FILE = 'session-id'

function isPanesSession(payload) {
  if (!PANE.queue) return true
  let id = ''
  try { id = fs.readFileSync(path.join(PANE.queue, SESSION_FILE), 'utf8').trim() } catch { /* none */ }
  return !id || id === payload.session_id
}

// ---- session start, on disk --------------------------------------------------------------------
// Claude Code runs the SessionStart hooks BEFORE its screen is up, and then never writes this
// hook's terminalSequence: measured on 2.1.294 (2026-10-08) in a pane-like terminal, the hook ran
// 250 ms before the screen came up and no OSC 777 followed in 34 s. So at an ordinary start a pane
// never hears "ready". (After a folder-trust question it does, because the screen is up by then,
// which is how this went unnoticed.)
//
// So the start is ALSO written to a file in TRUNKR_QUEUE_DIR, this pane's own dir, resolved and
// guarded in main like the prompt queue below: no path math here. It holds exactly the state the
// terminalSequence carries, and Trunkr hands it to the pane where the line did not arrive. The
// name can never be taken for a queued prompt (QUEUE_ENTRY_RE).
const SESSION_START_FILE = 'session-started.json'

function noteSessionStart(state) {
  const dir = PANE.queue
  if (!dir) return
  try {
    fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(path.join(dir, SESSION_START_FILE), JSON.stringify(state))
  } catch { /* a hook must never crash: without the file the pane hears nothing, as before */ }
}

// The session is over: a file that says "started" must not outlive it.
function forgetSessionStart() {
  const dir = PANE.queue
  if (!dir) return
  try { fs.rmSync(path.join(dir, SESSION_START_FILE), { force: true }) } catch { /* ignore */ }
}

// Called for every event main() reports; acts on the two that begin and end a session. A compact's
// SessionStart never gets here (main() returns before it), so 'start' is a session that really begins.
function trackSession(event, state) {
  if (event === 'start') noteSessionStart(state)
  else if (event === 'end') forgetSessionStart()
}

function fmtDuration(ms) {
  const s = Math.round(ms / 1000)
  if (s < 60) return s + 's'
  const m = Math.floor(s / 60)
  return m + 'm' + (s % 60) + 's'
}

// ---- main() and the steps it is made of ---------------------------------------------------------
// Every disk access on the way carries its own try/catch, so a failing one never costs the line or
// the exit code. It can cost what that access fed, though: an unreadable subagents dir
// counts as no subagents, so a mid-turn Stop is then taken for the final one.

const SILENT = JSON.stringify({ suppressOutput: true })
// A main agent with these keys is not at work.
const RESTING_KEYS = ['done', 'input', 'ready', 'idle']

// A subagent's own event: its start, its end, or a tool call (Claude Code marks those with
// agent_id). It keeps the subagent count, and its line repeats the main agent's with the fresh one,
// so parallel subagents no longer take turns in the header (#457). undefined: not a subagent's.
function subagentEvent(event, payload, sid) {
  const id = safeId(payload.agent_id)
  const tool = event === 'pre' || event === 'post'
  if (tool) {
    const k = keyForEvent(event, payload.tool_name)
    // The main agent's own call, or a subagent that waits on the user: the normal way.
    if (!id || k === 'input') return undefined
    // An internal agent (prompt suggestions, /btw) started no marker: its calls say nothing.
    if (!fs.existsSync(path.join(subDir(sid), id))) return SILENT
  } else if (event === 'subagent-start') {
    addSubagent(sid, payload.agent_id)
  } else if (event === 'subagent-stop') {
    removeSubagent(sid, payload.agent_id, runningAgents(payload) !== null)
  } else return undefined
  const main = readJsonFile(mainFile(sid))
  const mk = main && typeof main.k === 'string' ? main.k : ''
  const working = mk !== '' && !RESTING_KEYS.includes(mk)
  // A start or an end reports no work of its own: an internal agent's SubagentStop comes after
  // the Done. Nor does a call while the main agent waits on the answer to its own question.
  if (!working && (!tool || (mk === 'input' && main.ask))) return SILENT
  // Any other wait (a permission prompt, an elicitation) ends with a call, as before: it may have
  // been this subagent's.
  const state = working ? main : { k: 'subagent', label: LABELS.subagent }
  if (!working) {
    const mode = resolveMode(payload)
    if (mode) state.mode = mode
    if (safeId(payload.session_id)) state.sid = safeId(payload.session_id)
  }
  const sub = countSubagents(sid)
  if (sub > 0) state.sub = sub
  attachUsage(state)
  return JSON.stringify({ suppressOutput: true, terminalSequence: buildSequence(state) })
}

// The events main() answers with a bare suppressOutput: it does their bookkeeping and returns true.
function handledSilently(event, payload, sid) {
  // SessionStart on compact fires mid-turn — don't reset the turn timer or counters.
  if (event === 'start' && payload.source === 'compact') return true
  // A notification nobody has to answer is noise (isSilentNotification); permission prompts and
  // real input requests pass through.
  return event === 'notify' && !needsApprovalFrom(event, payload) && isSilentNotification(payload)
}

// Turn timer: stamp on prompt, read elapsed on the FINAL stop, clear at boundaries. Returns the
// elapsed time for the line ('' when this event reports none).
function turnDuration(event, sid, liveSubs) {
  let dur = ''
  try {
    if (event === 'prompt') {
      fs.mkdirSync(DIR, { recursive: true })
      fs.writeFileSync(turnFile(sid), String(Date.now()))
    } else if (event === 'stop' && liveSubs === 0) {
      const ts = parseInt(fs.readFileSync(turnFile(sid), 'utf8'), 10)
      if (Number.isFinite(ts)) dur = fmtDuration(Date.now() - ts)
      fs.rmSync(turnFile(sid), { force: true })
    }
  } catch { /* ignore */ }
  return dur
}

// File-mention mirror: on prompt submit, if enabled per-pane, attach the @-mentioned paths so
// Trunkr can reveal them in the Files panel. Best-effort — never disturb Pulse.
function attachMentions(event, payload, state) {
  if (event !== 'prompt' || !PANE.mentions) return
  try {
    const files = extractMentions(typeof payload.prompt === 'string' ? payload.prompt : '')
    if (files.length) state.files = files
  } catch { /* mentions are best-effort */ }
}

// The last-known plan usage (readUsage) onto the line. Best-effort — never disturb Pulse.
function attachUsage(state) {
  try {
    const u = readUsage()
    if (u) {
      if (typeof u.wk === 'number') state.wk = u.wk
      if (typeof u.s5 === 'number') state.s5 = u.s5
    }
  } catch { /* usage is best-effort */ }
}

// A follow-up the user queued in Trunkr, as the continuation `out` hands back to Claude Code.
function attachQueuedPrompt(out) {
  try {
    const queued = takeQueuedPrompt()
    if (queued) {
      // TOP-LEVEL decision/reason: that is the Stop (and PostToolUse) contract. The
      // `hookSpecificOutput` wrapper belongs to OTHER events (PreToolUse, UserPromptSubmit,
      // PermissionRequest); for Stop it is an unknown key, silently ignored — which is exactly how
      // the first version drained the queue into nothing (#659). Mirrors stopHookContinuePayload.
      out.decision = 'block'
      out.reason = 'Queued by the user in Trunkr:\n\n' + queued
    }
  } catch { /* a hook must never crash — an undelivered prompt just waits for the next Stop */ }
}

// Returns the JSON string to write to stdout. Pure re: stdout — no side effects there, so the
// caller controls flushing before exit (issue #194: a bare process.exit(0) can truncate a large
// async pipe write on macOS/Linux, same trap knowledge/hook.cjs already guards against).
function main() {
  // Outside Trunkr: do nothing (never touch a foreign terminal). Nor where the former hook answers:
  // the event would be reported twice, and its pane's queued prompt taken by the wrong one.
  if (!PANE.id || (PANE.former && formerHookRuns())) return SILENT

  const arg = process.argv[2] || 'pre'
  // StopFailure runs instead of Stop when the turn ends on an API error (a rate limit, say): the
  // same end of the turn, but it takes no decision, so it cannot hand over a queued prompt (#418).
  const failed = arg === 'stop-failure'
  const event = failed ? 'stop' : arg
  const payload = readStdin()
  const sid = sidOf(payload)
  // A subagent's API error raises StopFailure too, with its agent_id: not the end of the main turn.
  if (failed && payload.agent_id) return JSON.stringify({ suppressOutput: true })

  const fromSubagent = subagentEvent(event, payload, sid)
  if (fromSubagent !== undefined) return fromSubagent
  if (handledSilently(event, payload, sid)) return SILENT

  // Subagents still running: the ones a Stop lists, else those whose SubagentStop hasn't fired. A
  // Stop while some are still running is only a
  // turn boundary, not the end of the work — keep the markers AND the turn timer so the final
  // Stop (count 0) reports the real Done with the full duration (issue #124).
  const listed = event === 'stop' ? runningAgents(payload) : null
  const liveSubs = listed === null ? countSubagents(sid) : listed
  const dur = turnDuration(event, sid, liveSubs)
  if (event === 'start' || event === 'end' || (event === 'stop' && liveSubs === 0)) clearSubagents(sid)

  // Plan usage: refresh in the background at turn boundaries, and attach the last-known reading to
  // this line (attachUsage). Fully guarded — a usage hiccup must never disturb the Pulse status.
  try { maybeRefreshUsage(event) } catch { /* ignore */ }

  const sub = listed === null ? countSubagents(sid) : listed
  const state = deriveState(event, payload, {
    sub: sub, dur: dur, model: payload.model, sid: safeId(payload.session_id)
  })
  // A hint only, as a passing "too many requests" comes under the same name: Trunkr looks for the
  // row Claude Code wrote about it.
  if (failed) state.failed = true
  if (failed && payload.error === 'rate_limit') state.limit = true
  // shortcut: a session killed before its SessionEnd leaves this file (a few hundred bytes), like
  // its turn-start file; prune by age if that ever matters.
  if (event !== 'end') keepMainState(sid, state, event === 'pre' && state.k === 'input' && !safeId(payload.agent_id))
  attachMentions(event, payload, state)
  attachUsage(state)
  const out = { suppressOutput: true, terminalSequence: buildSequence(state) }
  const own = isPanesSession(payload)
  if (own) trackSession(event, state)

  // A queued follow-up turns this Stop into a continuation. Only on the FINAL stop (no subagent
  // still running): an intermediate Stop is a turn boundary inside ongoing work, and consuming a
  // prompt there would hand Claude the next task while it is still busy with this one.
  if (event === 'stop' && liveSubs === 0 && !failed && own) {
    attachQueuedPrompt(out)
    // Claude goes on with the queued prompt: report it as its prompt would be, not Done.
    if (out.decision === 'block') {
      turnDuration('prompt', sid, 0)
      const working = deriveState('prompt', payload, { sid: state.sid })
      attachUsage(working)
      out.terminalSequence = buildSequence(working)
    }
  }
  return JSON.stringify(out)
}

if (require.main === module) {
  // Backstop for an error no try/catch can see (an event or callback on a later tick): unhandled,
  // Node prints its stack to stderr and exits 1 before the JSON below counts. Only when run as the
  // hook, never when a test require()s this file.
  process.on('uncaughtException', () => { /* a hook must never crash */ })
  if ((process.argv[2] || '') === 'usage-refresh') {
    // Detached background worker: run the async fetch to completion (NO immediate process.exit —
    // that kills the socket). A hard cap guarantees it can never linger; .unref() so the timer
    // alone doesn't keep the process alive once the request is done.
    setTimeout(() => { try { process.exit(0) } catch { /* */ } }, 8000).unref()
    try { refreshUsage() } catch { /* a hook must never crash */ }
  } else {
    let out = '{"suppressOutput":true}'
    try { out = main() } catch { /* a hook must never crash */ }
    // Exit only AFTER stdout has drained — process.exit() truncates a large async pipe write on
    // macOS/Linux (e.g. a state.files payload), dropping the tail of the emitted JSON. Same fix as
    // knowledge/hook.cjs.
    process.stdout.write(out, () => process.exit(0))
  }
}

module.exports = { SESSION_START_FILE, takeQueuedPrompt, keyForTool, keyForEvent, deriveDetail, resolveMode, deriveState, buildSequence, USAGE_URL, pctOf, limitsFrom, resetsFrom, usageCacheFrom, usageCacheToWrite, extractMentions, isSilentNotification, safeId, readStdin }
