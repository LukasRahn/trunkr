#!/usr/bin/env node
/*
 * Manifold Pulse — Claude Code hook.
 *
 * Reports the running agent's state back to Manifold by writing a private OSC 777 line into the
 * pane's terminal (via the hook's `terminalSequence` output, which Claude Code writes to the PTY).
 * Manifold's xterm parses `ESC ] 777 ; manifold ; <json> BEL` per pane.
 *
 * Bundled with Manifold and registered into Claude Code's settings.json when the user enables
 * "Manifold Pulse" in Settings. Invoked as: node hook.cjs <event>
 *
 * Invariants: must NEVER crash, block, or print to stderr (Claude Code runs it on every tool call).
 * Emits nothing unless MANIFOLD_PANE_ID is set, so it's a no-op outside Manifold.
 *
 * CommonJS + zero dependencies on purpose: maximally portable and directly `require`-able by the
 * unit test (which exercises the pure helpers below).
 */
'use strict'
const fs = require('fs')
const os = require('os')
const path = require('path')

const BASE = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude')
const DIR = path.join(BASE, 'manifold-pulse')

// --- Plan-usage readout (Week/5h %) for the pane's Claude account ---------------------------------
// The hook NEVER fetches inline (it must never block Claude — gotcha #10). Instead each invocation
// reads a small cache file (microseconds) and attaches the last-known usage to the OSC line; at turn
// boundaries, if the cache is stale, it spawns a DETACHED, unref'd worker (`node hook.cjs
// usage-refresh`) that does the HTTPS GET and writes the cache for next time. Per-account for free:
// BASE follows CLAUDE_CONFIG_DIR, which login accounts set (resolveAccountEnv).
const USAGE_CACHE = path.join(DIR, 'usage-cache.json')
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

// Every limit the endpoint reports, with its reset time (#1204) — for Manifold's account cards in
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

// Last-known usage to attach to the OSC line, or null if absent / too old to trust. Gated on
// MANIFOLD_USAGE (Manifold sets it per-pane only when the Pulse "account usage" sub-flag is on).
function readUsage() {
  if (!process.env.MANIFOLD_USAGE) return null
  const c = readJsonFile(USAGE_CACHE)
  if (!c || typeof c.at !== 'number' || Date.now() - c.at > USAGE_SHOW_MS) return null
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
  if (!process.env.MANIFOLD_USAGE) return
  if (event !== 'start' && event !== 'prompt' && event !== 'stop') return
  const c = readJsonFile(USAGE_CACHE)
  if (c && typeof c.at === 'number' && Date.now() - c.at < USAGE_TTL_MS) return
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
      'user-agent': 'manifold-pulse'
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
// the OSC payload — display truncation is the renderer's job (CSS ellipsis), so a wide/maximized
// pane can use its full header width instead of showing a 40-char stump.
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

// Build the PulsePayload object Manifold parses. Pure — no I/O.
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
  if (typeof extra.sub === 'number' && extra.sub > 0) {
    out.sub = extra.sub
    // Who they are and what each does (#458). Electron's parser ignores the field.
    if (Array.isArray(extra.subs) && extra.subs.length) out.subs = extra.subs
  }
  if (extra.dur) out.dur = extra.dur
  // The active model is only in the payload at SessionStart; report it once so Manifold can show it.
  if (event === 'start' && typeof extra.model === 'string' && extra.model) out.model = extra.model
  // Claude Code's session_id (#721) — Manifold's Usage page uses it to filter down to this pane's
  // session. Already run through safeId by the caller; deliberately NOT the sidOf() 'default'
  // fallback, which is a placeholder and matches no real session.
  if (typeof extra.sid === 'string' && extra.sid) out.sid = extra.sid
  // Claude Code's working folder, which follows its `cd` (#398): Manifold offers to follow an agent
  // that moved to another repository. Electron's parser ignores the field.
  if (payload && typeof payload.cwd === 'string' && payload.cwd) out.cwd = payload.cwd
  return out
}

// The private OSC line Manifold parses (ESC ] 777 ; manifold ; <json> BEL).
function buildSequence(state) {
  return '\x1b]777;manifold;' + JSON.stringify(state) + '\x07'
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
  for (const p of [subDir(sid), actDir(sid), mainFile(sid)]) {
    try { fs.rmSync(p, { recursive: true, force: true }) } catch { /* ignore */ }
  }
}

// What each running subagent is and does (#458): a file per subagent, never in the marker folder,
// whose file count is the subagent count (Electron's copy of this hook counts every file there).
function actDir(sid) { return path.join(DIR, 'subagent-acts', sid) }
// The main agent's last line: what a subagent's event repeats (#457).
function mainFile(sid) { return path.join(DIR, 'subagent-acts', sid + '.json') }
const SUBS_MAX = 6 // the office's meeting table has six seats

function noteActivity(sid, id, type, k) {
  try {
    const file = path.join(actDir(sid), id)
    const t = truncate(type, 40) || (readJsonFile(file) || {}).t || ''
    fs.mkdirSync(actDir(sid), { recursive: true })
    fs.writeFileSync(file, JSON.stringify({ t: t, k: k }))
  } catch { /* ignore */ }
}

// The running subagents in the order they started, at most SUBS_MAX: id, type, what it does.
function listSubagents(sid) {
  try {
    const started = []
    for (const f of fs.readdirSync(subDir(sid))) {
      try { started.push([fs.statSync(path.join(subDir(sid), f)).mtimeMs, f]) } catch { /* ignore */ }
    }
    return started.sort((a, b) => a[0] - b[0]).slice(0, SUBS_MAX).map(([, f]) => {
      const a = readJsonFile(path.join(actDir(sid), f)) || {}
      const s = { id: f.slice(0, 64) }
      if (typeof a.t === 'string' && a.t) s.t = a.t
      if (typeof a.k === 'string') s.k = a.k
      return s
    })
  } catch { return [] }
}

// Keeps `state`, the main agent's line, minus what only this event says. `ask`: it waits on the
// answer to its own question.
function keepMainState(sid, state, ask) {
  try {
    const kept = Object.assign({}, state)
    for (const f of ['files', 'wk', 's5', 'sub', 'subs']) delete kept[f]
    if (ask) kept.ask = true
    fs.mkdirSync(path.dirname(mainFile(sid)), { recursive: true })
    fs.writeFileSync(mainFile(sid), JSON.stringify(kept))
  } catch { /* ignore */ }
}
// ---- prompt queue (per-pane follow-up tasks) ----------------------------------------------------
// MANIFOLD_QUEUE_DIR is this pane's OWN queue dir, resolved and guarded in main — the hook does no
// path math, so a hostile value can only point this at a directory main already vouched for.
// Unset (a pane spawned by an older build, or any Claude outside Manifold) → the whole feature is
// inert. One file per prompt: taking the oldest is a readdir + unlink with no read-modify-write, so
// main appending while this pops can never lose an entry.
const QUEUE_ENTRY_RE = /^\d{10}-[a-z0-9]{6}\.txt$/

// ---- loops (#291) ------------------------------------------------------------------------------
// A loop entry stays on disk and is delivered again at every Stop, until the agent's answer ENDS on
// the done line or its rounds are used up. Its files (format in crates/pulse/src/queue.rs, which
// this mirrors): <base>.loop.json, written once by the app, and one empty <base>.round-<k> per
// delivered round, made here only, so nobody reads-modifies-writes a shared file.
const LOOP_MAX_ROUNDS = 10
const LOOP_DEFAULT_ROUNDS = 5
const LOOP_MAX_GOAL = 200
const LOOP_DONE_TOKEN = 'MANIFOLD-LOOP-DONE'

function loopBase(name) { return name.replace(/\.txt$/, '') }
function loopSpec(raw) {
  try {
    const v = JSON.parse(raw)
    const goal = v && typeof v.goal === 'string' ? v.goal.replace(/\s+/g, ' ').trim().slice(0, LOOP_MAX_GOAL) : ''
    if (!goal) return null
    const n = typeof v.max === 'number' ? Math.trunc(v.max) : NaN
    return { goal: goal, max: Number.isFinite(n) ? Math.min(LOOP_MAX_ROUNDS, Math.max(1, n)) : LOOP_DEFAULT_ROUNDS }
  } catch { return null }
}
// Done = the LAST non-empty line of the answer is the token, as the round asks. Markdown around it
// (`code`, **bold**) and a closing period are still that line; anything else on it is not, and the
// token anywhere earlier never counts. The answer is the Stop input's `last_assistant_message`
// (measured on Claude Code 2.1.316); a build without it just runs to the cap.
function hasDoneLine(text) {
  if (typeof text !== 'string') return false
  const lines = text.split('\n').filter((l) => l.trim())
  const last = lines.length ? lines[lines.length - 1].trim() : ''
  // A longer line cannot be the token, and the cap keeps the strips below on a few characters.
  if (last.length > LOOP_DONE_TOKEN.length + 8) return false
  const unwrap = (s) => s.replace(/^[`*]+|[`*]+$/g, '')
  return unwrap(unwrap(last).replace(/\.$/, '')) === LOOP_DONE_TOKEN
}
// Removes a loop entry, its .txt FIRST, and nothing else when that fails (false). The other order
// could leave a .txt without its meta, which the next Stop would deliver once more as a plain entry.
// A sidecar left behind once the .txt is gone matches no entry, so it is inert.
function removeLoopFiles(dir, name, all) {
  try { fs.unlinkSync(path.join(dir, name)) } catch { return false }
  const base = loopBase(name)
  for (const f of all) {
    if (f === base + '.loop.json' || f.startsWith(base + '.round-')) {
      try { fs.unlinkSync(path.join(dir, f)) } catch { /* best effort: inert without the .txt */ }
    }
  }
  return true
}
function countRounds(name, all) {
  const prefix = loopBase(name) + '.round-'
  return all.filter((f) => f.startsWith(prefix) && /^\d{1,2}$/.test(f.slice(prefix.length))).length
}
// The loop meta of an entry, or null (none, or one that does not parse = a plain entry).
function readLoopSpec(dir, name, all) {
  const meta = loopBase(name) + '.loop.json'
  if (!all.includes(meta)) return null
  try { return loopSpec(fs.readFileSync(path.join(dir, meta), 'utf8')) } catch { return null }
}
// One loop entry's turn: `text` to deliver; `skip` when the loop is over (its files are removed
// here) and the next entry is up; `stop` when nothing may be delivered this Stop: the round could not
// be recorded (it would never count toward the cap), or the finished entry could not be removed.
function takeLoopRound(dir, name, text, spec, all, payload) {
  const rounds = countRounds(name, all)
  if (rounds >= spec.max || (rounds > 0 && hasDoneLine(payload && payload.last_assistant_message))) {
    return removeLoopFiles(dir, name, all) ? { skip: true } : { stop: true }
  }
  try { fs.writeFileSync(path.join(dir, loopBase(name) + '.round-' + (rounds + 1)), '', { flag: 'wx' }) } catch { return { stop: true } }
  return {
    text: text + '\n\nRound ' + (rounds + 1) + ' of ' + spec.max + ', until: ' + spec.goal + '. Once there, end with ' +
      LOOP_DONE_TOKEN + ' on a line of its own.'
  }
}

// Claude Code runs no Stop hook when the user interrupts (Esc), so a loop cut short keeps its round
// markers, and the NEXT ordinary turn's Stop would deliver its next round and judge it by that turn's
// unrelated answer. So a prompt ends every loop of this pane that has delivered a round; one still
// waiting for its first round stays queued. A round raises no prompt event itself: a Stop-hook block
// continues the SAME turn (measured on 2.1.316: two Stops, one prompt). The turns Claude Code starts
// on its own say so in `source` and leave a loop running; a typed prompt sends no `source` there, so
// anything else counts as typed: a loop may end early. A turn that ended with no Stop (an Esc, say)
// followed by such a machine turn does run a round unasked; the cap still holds it.
const MACHINE_PROMPT_SOURCES = ['system', 'loop_wakeup', 'schedule_wakeup', 'poll_event']

function endInterruptedLoops(payload) {
  const dir = process.env.MANIFOLD_QUEUE_DIR
  if (!dir || MACHINE_PROMPT_SOURCES.includes(payload && payload.source)) return
  let all
  try { all = fs.readdirSync(dir) } catch { return }
  for (const name of all) {
    if (QUEUE_ENTRY_RE.test(name) && countRounds(name, all) > 0) removeLoopFiles(dir, name, all)
  }
}

// Deliberately mirrors shared/prompt-queue.ts rather than importing it: the hook runs OUTSIDE the
// build, under the plain `node` Claude Code spawns, with no bundler and no access to src/. The
// duplication is one regex and one sort — pinned on both sides by hook.test.ts. `payload` is the
// Stop input (only a loop entry looks at it).
function takeQueuedPrompt(payload) {
  const dir = process.env.MANIFOLD_QUEUE_DIR
  if (!dir) return null
  let all
  let names
  // Explicit code-unit comparator, mirroring sortQueueEntries in shared/prompt-queue.ts. A bare
  // .sort() happens to give the same order for these zero-padded ASCII names, but the two sides of
  // this duplication have to say the same thing — and a default sort is the footgun Sonar S2871 is
  // about. NOT localeCompare: locale-independent order is the whole point of the padding.
  const byName = (a, b) => (a < b ? -1 : a > b ? 1 : 0)
  try {
    all = fs.readdirSync(dir)
    names = all.filter((n) => QUEUE_ENTRY_RE.test(n)).sort(byName)
  } catch { return null }
  for (const name of names) {
    const file = path.join(dir, name)
    let text
    try { text = fs.readFileSync(file, 'utf8') } catch { continue }
    // A loop entry is kept and delivered again; its meta decides.
    const spec = text.trim() ? readLoopSpec(dir, name, all) : null
    if (spec) {
      const round = takeLoopRound(dir, name, text, spec, all, payload)
      if (round.stop) return null
      if (round.text) return round.text
      continue
    }
    // Unlink BEFORE returning: a prompt that is delivered but still on disk would be delivered again
    // on the next Stop, forever. Losing one to a failed unlink is bad; an infinite loop is worse.
    try { fs.unlinkSync(file) } catch { return null }
    if (text.trim()) return text
  }
  return null
}

// ---- session start, on disk --------------------------------------------------------------------
// Claude Code runs the SessionStart hooks BEFORE its screen is up, and then never writes this
// hook's terminalSequence: measured on 2.1.294 (2026-10-08) in a pane-like terminal, the hook ran
// 250 ms before the screen came up and no OSC 777 followed in 34 s. So at an ordinary start a pane
// never hears "ready". (After a folder-trust question it does, because the screen is up by then,
// which is how this went unnoticed.)
//
// So the start is ALSO written to a file in MANIFOLD_QUEUE_DIR, this pane's own dir, resolved and
// guarded in main like the prompt queue below: no path math here. It holds exactly the state the
// terminalSequence carries, and Manifold hands it to the pane where the line did not arrive. The
// name can never be taken for a queued prompt (QUEUE_ENTRY_RE).
const SESSION_START_FILE = 'session-started.json'

function noteSessionStart(state) {
  const dir = process.env.MANIFOLD_QUEUE_DIR
  if (!dir) return
  try {
    fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(path.join(dir, SESSION_START_FILE), JSON.stringify(state))
  } catch { /* a hook must never crash: without the file the pane hears nothing, as before */ }
}

// The session is over: a file that says "started" must not outlive it.
function forgetSessionStart() {
  const dir = process.env.MANIFOLD_QUEUE_DIR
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
// the exit code (gotcha #10). It can cost what that access fed, though: an unreadable subagents dir
// counts as no subagents, so a mid-turn Stop is then taken for the final one.

const SILENT = JSON.stringify({ suppressOutput: true })
// A main agent with these keys is not at work.
const RESTING_KEYS = ['done', 'input', 'ready', 'idle']

// A subagent's own event: its start, its end, or a tool call (Claude Code marks those with
// agent_id). It keeps the subagent list, and its line repeats the main agent's with the fresh list,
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
    noteActivity(sid, id, payload.agent_type, k)
  } else if (event === 'subagent-start') {
    addSubagent(sid, payload.agent_id)
    if (id) noteActivity(sid, id, payload.agent_type, 'thinking')
  } else if (event === 'subagent-stop') {
    removeSubagent(sid, payload.agent_id, runningAgents(payload) !== null)
    try { if (id) fs.rmSync(path.join(actDir(sid), id), { force: true }) } catch { /* ignore */ }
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
  if (sub > 0) Object.assign(state, { sub: sub, subs: listSubagents(sid) })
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
// Manifold can reveal them in the Files panel. Best-effort — never disturb Pulse.
function attachMentions(event, payload, state) {
  if (event !== 'prompt' || !process.env.MANIFOLD_FILE_MENTIONS) return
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

// A follow-up the user queued in Manifold, as the continuation `out` hands back to Claude Code.
function attachQueuedPrompt(out, payload) {
  try {
    const queued = takeQueuedPrompt(payload)
    if (queued) {
      // TOP-LEVEL decision/reason: that is the Stop (and PostToolUse) contract. The
      // `hookSpecificOutput` wrapper belongs to OTHER events (PreToolUse, UserPromptSubmit,
      // PermissionRequest); for Stop it is an unknown key, silently ignored — which is exactly how
      // the first version drained the queue into nothing (#659). Mirrors stopHookContinuePayload.
      out.decision = 'block'
      out.reason = 'Queued by the user in Manifold:\n\n' + queued
    }
  } catch { /* a hook must never crash — an undelivered prompt just waits for the next Stop */ }
}

// Returns the JSON string to write to stdout. Pure re: stdout — no side effects there, so the
// caller controls flushing before exit (issue #194: a bare process.exit(0) can truncate a large
// async pipe write on macOS/Linux, same trap knowledge/hook.cjs already guards against).
function main() {
  // Outside Manifold: do nothing (never touch a foreign terminal).
  if (!process.env.MANIFOLD_PANE_ID) return JSON.stringify({ suppressOutput: true })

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
    sub: sub, subs: sub > 0 ? listSubagents(sid).slice(0, sub) : [], dur: dur, model: payload.model,
    sid: safeId(payload.session_id)
  })
  // shortcut: a session killed before its SessionEnd leaves this file (a few hundred bytes), like
  // its turn-start file; prune by age if that ever matters.
  if (event !== 'end') keepMainState(sid, state, event === 'pre' && state.k === 'input' && !safeId(payload.agent_id))
  attachMentions(event, payload, state)
  attachUsage(state)
  const out = { suppressOutput: true, terminalSequence: buildSequence(state) }
  trackSession(event, state)
  if (event === 'prompt') endInterruptedLoops(payload)

  // A queued follow-up turns this Stop into a continuation. Only on the FINAL stop (no subagent
  // still running): an intermediate Stop is a turn boundary inside ongoing work, and consuming a
  // prompt there would hand Claude the next task while it is still busy with this one.
  if (event === 'stop' && liveSubs === 0 && !failed) {
    attachQueuedPrompt(out, payload)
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

module.exports = { SESSION_START_FILE, LOOP_MAX_ROUNDS, LOOP_DEFAULT_ROUNDS, LOOP_MAX_GOAL, LOOP_DONE_TOKEN, takeQueuedPrompt, hasDoneLine, keyForTool, keyForEvent, deriveDetail, resolveMode, deriveState, buildSequence, USAGE_URL, pctOf, limitsFrom, resetsFrom, usageCacheFrom, usageCacheToWrite, extractMentions, isSilentNotification, safeId, readStdin }
