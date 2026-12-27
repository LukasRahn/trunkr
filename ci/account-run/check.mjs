// The account run's checks (#1006), one line per acceptance line of the issue, from what run.sh
// left in <out>: each start's exit code, the API's requests and mails, device B's files.
// Exit 1 when one fails.
//
//   node check.mjs <out>
import { existsSync, readFileSync } from 'node:fs'

const out = process.argv[2]
const read = (name) => existsSync(`${out}/${name}`) ? readFileSync(`${out}/${name}`, 'utf8') : ''
const lines = (name) => read(name).split('\n').filter(Boolean)
const json = (name) => { try { return JSON.parse(read(name)) } catch { return null } }
const starts = Object.fromEntries(lines('starts.txt').map((l) => l.split(' ')))
const passed = (name) => starts[name] === '0'
const requests = lines('api.jsonl').map((l) => JSON.parse(l))
const mails = lines('mail.jsonl').map((l) => JSON.parse(l))
let failed = 0

function check(name, ok, why) {
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${ok ? '' : `: ${why}`}`)
  if (!ok) failed = 1
}

// Whether `wanted` (method, path, status) came in this order among the requests, others between.
function inOrder(wanted) {
  let i = 0
  for (const r of requests) {
    if (i < wanted.length && `${r.method} ${r.path} ${r.status}` === wanted[i]) i++
  }
  return i === wanted.length ? null : `no ${wanted[i]} after ${wanted.slice(0, i).join(', ') || 'the start'}`
}

// 1. Sign up, sign out, sign in, a new password with the mailed code, delete.
const flow = inOrder([
  'POST /v1/register 200', 'POST /v1/logout 200', 'POST /v1/login 200', 'POST /v1/logout 200',
  'POST /v1/password/forgot 200', 'POST /v1/password/reset 200', 'POST /v1/login 200',
  'POST /v1/account/delete 200',
])
const codeMailed = mails.some((m) => m.to === 'flow@example.test' && /^ {4}\d{6}$/m.test(m.text))
check('account: sign up, sign out, sign in, reset the password with the mailed code, delete',
  passed('account') && !flow && codeMailed,
  !passed('account') ? `the scenario ended with ${starts.account ?? 'nothing'} (account/script.txt)`
    : flow ?? 'no reset code in the mail sink')

// 2. A's setting, project and theme file reach B.
const setupOk = ['a-setup', 'b-join', 'a-round-1', 'b-round-1'].filter((s) => !passed(s))
const b1 = json('b-config-1.json')
const theme1 = read('b-theme-1.json')
const projects = (b1?.workspaces ?? []).map((w) => w.name)
check('sync: a setting, a project and a theme file changed on A are on B after its round',
  !setupOk.length && b1?.settings?.fontSize === 17 && projects.includes('Runner') && theme1 !== '' && theme1 === read('theme-one.json'),
  setupOk.length ? `start ${setupOk.join(', ')} failed (its script.txt)`
    : `B has fontSize ${b1?.settings?.fontSize}, the projects ${JSON.stringify(projects)} and ${theme1 ? 'another' : 'no'} runner.json`)

// 3. With "Theme files" off on B, A's next theme change stays off B (and the setting still comes,
// so the round ran).
const roundsOk = ['a-round-2', 'c-join', 'b-round-2'].filter((s) => !passed(s))
const pushed = read('c-theme.json') !== '' && read('c-theme.json') === read('theme-two.json')
const b2 = json('b-config-2.json')
check('sync: with "Theme files" off on B, a theme change on A does not reach B',
  !roundsOk.length && b2?.settings?.fontSize === 19 && read('b-theme-2.json') === read('theme-one.json')
    && !(b2?.ui?.syncOn ?? []).includes('themes') && pushed,
  roundsOk.length ? `start ${roundsOk.join(', ')} failed (its script.txt)`
    : `B has fontSize ${b2?.settings?.fontSize}, syncOn ${JSON.stringify(b2?.ui?.syncOn)}, runner.json ${read('b-theme-2.json') === read('theme-one.json') ? 'unchanged' : 'changed'}, A's second theme ${pushed ? 'pushed' : 'not on a third device'}`)

// 4. The account's page shows its devices and ways in, and the API knows all the app asks for: a
// route the app has and this API lacks would go untested unseen.
const pages = inOrder(['GET /v1/account/methods 200'])
  ?? inOrder(['GET /v1/sessions 200'])
const unknown = [...new Set(requests.filter((r) => r.unknown).map((r) => `${r.method} ${r.path}`))]
check('account: the devices and sign-in methods were read, and the API had every route asked for',
  !pages && !unknown.length, pages ?? `api.mjs has no ${unknown.join(', ')}`)

// 5. Nothing left 127.0.0.1, and only the run's own accounts were used.
const outside = lines('proxy.jsonl')
const strangers = mails.filter((m) => !m.to.endsWith('@example.test'))
check('no request left 127.0.0.1 and no real account was used',
  outside.length === 0 && requests.some((r) => r.auth) && strangers.length === 0,
  outside.length ? `${outside.length} requests went out (proxy.jsonl): ${outside[0]}`
    : !requests.some((r) => r.auth) ? 'the app never asked the local API' : strangers.length ? `a mail to ${strangers[0].to}` : "")

process.exitCode = failed // not exit(): a piped stdout would lose its last lines
