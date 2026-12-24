#!/usr/bin/env node
// What of `~/.claude` reaches a login account's pane, measured on the installed Claude Code (#369).
// Run it by hand after a Claude Code update: CI has no `claude`.
//
// No real API and no real login: `claude -p` talks to a fake Anthropic API on 127.0.0.1, which
// records what would reach the model, in throwaway folders with a throwaway HOME and an allow-listed
// environment. Controls prove that what is absent could have been seen. Where the temp folder lies
// under the real home (Windows), the walk passes that too: what it finds reaches only the fake API,
// but a real `CLAUDE.md` up there stops `AGENTS.md` loading and fails its checks. Then point `TEMP`
// elsewhere. Exit 0: as Manifold expects. Exit 1: something changed. Exit 2: this could not run.
import fs from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { spawn, spawnSync } from 'node:child_process'

const WINDOWS = process.platform === 'win32'
const ROOT = fs.mkdtempSync(path.join(os.tmpdir(), 'claude-profile-probe-'))
let failed = 0

function check(ok, what) {
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`)
  if (!ok) failed++
}

const put = (file, text) => {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, text)
}

// The patterns of `manifold_pulse::accounts::home_excludes`; a test there keeps these two lists
// the same as its own.
const SYNTAX = '()[{}+?*|'
const INSTRUCTIONS = ['CLAUDE.md', 'AGENTS.md', 'rules/**']

function literal(text) {
  const one = (c) => {
    if (SYNTAX.includes(c)) return `[${c}]`
    return WINDOWS && /[A-Za-z]/.test(c) ? `[${c.toUpperCase()}${c.toLowerCase()}]` : c
  }
  return [...text].map(one).join('')
}
function homeExcludes(home) {
  const base = literal((WINDOWS ? home.replaceAll('\\', '/') : home).replace(/\/+$/, ''))
  return INSTRUCTIONS.map((file) => `${base}/.claude/${file}`)
}

/** One folder's worth of instructions and settings. No marker is part of another. */
function seed(dir, who) {
  const stamp = (name) => `MARK_${name}_${who}_END`
  put(path.join(dir, 'CLAUDE.md'), `${stamp('MEMORY')}\n`)
  put(path.join(dir, 'AGENTS.md'), `${stamp('AGENTSMD')}\n`)
  put(path.join(dir, 'rules', 'deep', 'r.md'), `${stamp('RULE')}\n`)
  put(path.join(dir, 'agents', `agent-${who}.md`), `---\nname: agent-${who}\ndescription: ${stamp('AGENT')}\n---\nx\n`)
  put(path.join(dir, 'commands', `cmd-${who}.md`), '---\ndescription: d\n---\nx\n')
  put(path.join(dir, 'skills', `skill-${who}`, 'SKILL.md'), `---\nname: skill-${who}\ndescription: d\n---\nx\n`)
  return { model: `model-${who}` }
}

const reaches = {
  MEMORY: (t, w) => t.includes(`MARK_MEMORY_${w}_END`),
  AGENTSMD: (t, w) => t.includes(`MARK_AGENTSMD_${w}_END`),
  RULE: (t, w) => t.includes(`MARK_RULE_${w}_END`),
  AGENT: (t, w) => t.includes(`MARK_AGENT_${w}_END`),
  COMMAND: (t, w) => t.includes(`- cmd-${w}`),
  SKILL: (t, w) => t.includes(`- skill-${w}`),
}
const all = Object.keys(reaches)
const from = (text, who) => all.filter((k) => reaches[k](text, who))

let request = null
const server = http.createServer((req, res) => {
  let body = ''
  req.on('data', (c) => (body += c))
  req.on('end', () => {
    if (!req.url.startsWith('/v1/messages') || req.url.includes('count_tokens')) {
      res.writeHead(200, { 'content-type': 'application/json' })
      return res.end('{"input_tokens":1}')
    }
    const j = JSON.parse(body)
    if (j.tools?.length) request = j
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    const ev = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`)
    const usage = { input_tokens: 1, output_tokens: 1, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }
    const message = { id: 'm', type: 'message', role: 'assistant', model: j.model, content: [], stop_reason: null, stop_sequence: null, usage }
    ev('message_start', { message })
    ev('content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
    ev('content_block_delta', { index: 0, delta: { type: 'text_delta', text: 'ok' } })
    ev('content_block_stop', { index: 0 })
    ev('message_delta', { delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } })
    ev('message_stop', {})
    res.end()
  })
})

function environment(home, profile, port, apiKey = true) {
  const keep = ['PATH', 'Path', 'SystemRoot', 'SystemDrive', 'ComSpec', 'PATHEXT', 'windir', 'ProgramFiles', 'ProgramData']
  const env = Object.fromEntries(keep.filter((k) => process.env[k]).map((k) => [k, process.env[k]]))
  const tmp = path.join(ROOT, 'tmp')
  fs.mkdirSync(tmp, { recursive: true })
  Object.assign(env, {
    HOME: home,
    USERPROFILE: home,
    APPDATA: path.join(home, 'AppData', 'Roaming'),
    LOCALAPPDATA: path.join(home, 'AppData', 'Local'),
    XDG_CONFIG_HOME: path.join(home, '.config'),
    XDG_CACHE_HOME: path.join(home, '.cache'),
    TEMP: tmp,
    TMP: tmp,
    TMPDIR: tmp,
    ANTHROPIC_BASE_URL: `http://127.0.0.1:${port}`,
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
    DISABLE_AUTOUPDATER: '1',
    DISABLE_TELEMETRY: '1',
    DISABLE_ERROR_REPORTING: '1',
    CI: '1',
  })
  if (WINDOWS) Object.assign(env, { HOMEDRIVE: path.parse(home).root.slice(0, 2), HOMEPATH: home.slice(2) })
  if (profile) env.CLAUDE_CONFIG_DIR = profile
  if (apiKey) env.ANTHROPIC_API_KEY = 'not-a-key'
  return env
}

function claude(args, cwd, env) {
  return new Promise((resolve) => {
    const child = spawn('claude', args, { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] })
    let out = ''
    child.stdout.on('data', (d) => (out += d))
    child.stderr.on('data', (d) => (out += d))
    const timer = setTimeout(() => child.kill(), 60_000)
    child.on('error', (e) => resolve({ code: -1, out: e.message }))
    child.on('close', (code) => {
      clearTimeout(timer)
      resolve({ code, out })
    })
  })
}

/** What one prompt under `profile` in `cwd` would send to the model. */
async function ask(cwd, home, profile, port) {
  request = null
  const args = ['-p', 'hello', '--output-format', 'json', '--no-session-persistence']
  const { code, out } = await claude(args, cwd, environment(home, profile, port))
  if (code !== 0 || !request) throw new Error(`claude failed (${code}): ${out.slice(0, 300)}`)
  return JSON.stringify(request)
}

let serial = 0
/** A fresh home holding a seeded `.claude` and a project, and a seeded profile beside it. */
function world(name, excludes) {
  const base = path.join(ROOT, String(serial++))
  const home = path.join(base, name)
  const profile = path.join(base, 'profile')
  const settings = seed(profile, 'PROFILE')
  put(path.join(home, '.claude', 'settings.json'), JSON.stringify(seed(path.join(home, '.claude'), 'HOME')))
  if (excludes) settings.claudeMdExcludes = homeExcludes(home)
  put(path.join(profile, 'settings.json'), JSON.stringify(settings))
  const project = path.join(home, 'src', 'proj')
  put(path.join(project, '.claude', 'CLAUDE.md'), 'MARK_OWN_MEMORY_END\n')
  put(path.join(project, '.claude', 'rules', 'p.md'), 'MARK_OWN_RULE_END\n')
  // No instructions of its own: there `AGENTS.md` steps in for an excluded `CLAUDE.md`.
  const bare = path.join(home, 'src', 'bare')
  fs.mkdirSync(bare, { recursive: true })
  return { home, profile, project, bare }
}

async function main() {
  const version = spawnSync('claude', ['--version'], { encoding: 'utf8', shell: WINDOWS })
  if (version.status !== 0) {
    console.error('no `claude` on PATH')
    process.exitCode = 2
    return
  }
  console.log(`Claude Code ${version.stdout.trim()}`)
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  const port = server.address().port

  // The control proves the markers can be seen at all.
  const plain = world('home', false)
  let text = await ask(plain.bare, plain.home, null, port)
  check(from(text, 'HOME').length === all.length, `no profile: all of ~/.claude loads (${from(text, 'HOME')})`)
  check(text.includes('"model":"model-HOME"'), 'no profile: its model')

  text = await ask(plain.bare, plain.home, plain.profile, port)
  // `AGENTS.md` has no user level: it only counts on the walk, so the account's own stays out.
  const ownKinds = all.filter((k) => k !== 'AGENTSMD')
  check(from(text, 'PROFILE').join() === ownKinds.join(), `profile: its own loads (${from(text, 'PROFILE')})`)
  check(text.includes('"model":"model-PROFILE"'), "profile: its model, not ~/.claude's")
  // Not a failure: the day this list is empty, Claude Code closed the walk and the excludes can go.
  const walk = from(text, 'HOME')
  console.log(`note without excludes, ~/.claude still gives: ${walk.join(' ') || 'nothing'}`)
  check(walk.every((k) => k === 'MEMORY' || k === 'RULE'), 'without excludes: only instructions cross')

  const outside = path.join(ROOT, 'outside')
  fs.mkdirSync(outside, { recursive: true })
  text = await ask(outside, plain.home, plain.profile, port)
  check(from(text, 'HOME').length === 0, 'outside the home folder: nothing of ~/.claude')

  /** With excludes nothing of ~/.claude loads, in a project with instructions and in one without,
   * and the project keeps its own. */
  async function shielded(w, what, spell = (p) => p) {
    const own = await ask(spell(w.project), w.home, w.profile, port)
    const bare = await ask(spell(w.bare), w.home, w.profile, port)
    const kept = own.includes('MARK_OWN_MEMORY_END') && own.includes('MARK_OWN_RULE_END')
    check([...from(own, 'HOME'), ...from(bare, 'HOME')].length === 0 && kept, what)
  }
  /** The same place without excludes loads ~/.claude, so `shielded` proves something there. */
  async function open(name, what, spell = (p) => p, prepare = () => {}) {
    const w = world(name, false)
    prepare(w)
    const seen = from(await ask(spell(w.bare), w.home, w.profile, port), 'HOME')
    check(seen.length > 0 || walk.length === 0, `control: ${what} loads ~/.claude without excludes`)
  }

  // Why `AGENTS.md` is on the list: with `CLAUDE.md` excluded it steps in.
  const partial = world('partial', true)
  const file = path.join(partial.profile, 'settings.json')
  const settings = JSON.parse(fs.readFileSync(file, 'utf8'))
  settings.claudeMdExcludes = settings.claudeMdExcludes.filter((p) => !p.endsWith('AGENTS.md'))
  fs.writeFileSync(file, JSON.stringify(settings))
  text = await ask(partial.bare, partial.home, partial.profile, port)
  check(from(text, 'HOME').includes('AGENTSMD') || walk.length === 0, 'control: AGENTS.md loads off the list')

  // Every home name and folder spelling that broke an earlier pattern.
  const names = ['home', 'Mixed Case', 'a(b)', 'a[b]', 'a]b', 'a{b}', 'a{b,c}', 'a+b', 'a!b', 'a@b', 'a$b', 'a^b', "O'Brien", 'a~b', 'a%b', 'a&b', 'a#b', 'a=b', 'a;b', 'a,b', 'a-b_c.d', 'Müller', '𠮷田', 'ǅabc', '+(x)', '!(x)', '@(x)']
  if (!WINDOWS) names.push('a|b')
  for (const name of names) await shielded(world(name, true), `excludes in a home called ${name}`)

  const spellings = WINDOWS ? { lower: (p) => p.toLowerCase(), upper: (p) => p.toUpperCase(), drive: (p) => p[0].toLowerCase() + p.slice(1) } : {}
  for (const [what, spell] of Object.entries(spellings)) {
    await open('Spelled', `a working folder in ${what} case`, spell)
    await shielded(world('Spelled', true), `excludes with the working folder in ${what} case`, spell)
  }

  const gitInit = (w) => {
    for (const dir of [w.project, w.bare]) spawnSync('git', ['init', '-q', dir])
  }
  await open('repo', 'a git repository', undefined, gitInit)
  const repo = world('repo', true)
  gitInit(repo)
  await shielded(repo, 'excludes in a git repository')

  // The login: one in ~/.claude must not count for an account without its own.
  const login = world('login', true)
  const oauth = { accessToken: 'x', refreshToken: 'y', expiresAt: Date.now() + 864e5, scopes: ['user:inference'], subscriptionType: 'max' }
  put(path.join(login.home, '.claude', '.credentials.json'), JSON.stringify({ claudeAiOauth: oauth }))
  const status = async (profile) => {
    const { out } = await claude(['auth', 'status'], login.home, environment(login.home, profile, port, false))
    return JSON.parse(out).loggedIn
  }
  check((await status(null)) === true, 'no profile: the login of ~/.claude counts')
  check((await status(login.profile)) === false, "profile: the login of ~/.claude does not count")
}

try {
  await main()
} catch (e) {
  console.error(e.message)
  process.exitCode = 2
} finally {
  server.close()
  fs.rmSync(ROOT, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
}
if (failed) {
  console.log(`${failed} failed`)
  process.exitCode = 1
}
