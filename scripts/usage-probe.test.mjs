import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { VARIANTS, summary, verdict } from './usage-probe.mjs'

const NOW = Date.parse('2026-12-15T00:00:00Z')
const ANSWER = {
  five_hour: { utilization: 12, resets_at: '2026-12-15T04:00:00Z' },
  seven_day: { utilization: 40 },
  extra_usage: { utilization: 5 },
  cedar_ember: { eligible: true, grants: [{ resets_left: 2, ends_at: '2026-12-20T00:00:00Z' }] },
}

test("the hook's own URL comes first, Claude Code's adds skip_spend, the bare one has no query", () => {
  assert.deepEqual(VARIANTS.map(([n]) => n), ['hook', 'claude-code', 'bare'])
  assert.match(VARIANTS[0][1], /\?cedar_ember=1$/)
  assert.match(VARIANTS[1][1], /\?cedar_ember=1&skip_spend=1$/)
  assert.doesNotMatch(VARIANTS[2][1], /\?/)
})

test('an answer reads as the card would show it', () => {
  const s = summary(200, ANSWER, NOW)
  assert.deepEqual([s.bars, s.resets, s.extraUsage, s.resetsBlock], [3, 2, true, true])
  assert.deepEqual(summary(401, { error: 'x' }, NOW).bars, 0)
  assert.deepEqual(summary(200, null, NOW).keys, [])
})

test('the verdict fails only when the hook gets no bars, and tells whether skip_spend drops extra usage', () => {
  const { extra_usage, ...without } = ANSWER
  const v = verdict({ hook: summary(200, ANSWER, NOW), 'claude-code': summary(200, without, NOW) })
  assert.equal(v.ok, true)
  assert.ok(v.lines.some((l) => l.includes('drops extra_usage')))
  const refused = verdict({ hook: summary(400, null, NOW), 'claude-code': summary(200, ANSWER, NOW) })
  assert.equal(refused.ok, false)
  assert.match(refused.lines[0], /^FAIL/)
  const unanswered = verdict({ hook: summary(200, ANSWER, NOW), 'claude-code': summary(429, null, NOW) })
  assert.ok(unanswered.lines.some((l) => l.includes('HTTP 429: point 2 not answered')))
  const { cedar_ember, ...noResets } = ANSWER
  const none = verdict({ hook: summary(200, noResets, NOW), 'claude-code': summary(200, ANSWER, NOW) })
  assert.match(v.lines[1], /has the limit resets block/)
  assert.match(none.lines[1], /has no limit resets block/)
  // The block without a number is no bar on the card.
  assert.equal(summary(200, { ...ANSWER, extra_usage: { utilization: null } }, NOW).extraUsage, false)
})

const SECRET = 'FAKE-SECRET-TOKEN'

// Runs the script on a login of its own, with a `fetch` that only notes what it was asked.
function run({ login, status = 200, body = ANSWER, args = () => [] }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'usage-probe-'))
  try {
    if (login) fs.writeFileSync(path.join(dir, '.credentials.json'), JSON.stringify({ claudeAiOauth: login }))
    const asked = path.join(dir, 'asked.jsonl')
    const stub = path.join(dir, 'stub.mjs')
    fs.writeFileSync(
      stub,
      `import fs from 'node:fs'
globalThis.fetch = async (url, o) => {
  fs.appendFileSync(${JSON.stringify(asked)}, JSON.stringify({ url, redirect: o.redirect, auth: o.headers.authorization }) + '\\n')
  if (${status} === 0) throw new TypeError('Bearer ${SECRET}')
  return new Response(${JSON.stringify(JSON.stringify(body))}, { status: ${status} || 200 })
}
`,
    )
    const script = fileURLToPath(new URL('./usage-probe.mjs', import.meta.url))
    const r = spawnSync(process.execPath, ['--import', pathToFileURL(stub).href, script, dir, ...args(dir)], {
      encoding: 'utf8',
      timeout: 30000,
    })
    const saved = path.join(dir, 'saved')
    return {
      code: r.status,
      out: r.stdout + r.stderr,
      asked: fs.existsSync(asked) ? fs.readFileSync(asked, 'utf8').trim().split('\n').map((l) => JSON.parse(l)) : [],
      saved: fs.existsSync(saved) ? fs.readdirSync(saved).map((f) => fs.readFileSync(path.join(saved, f), 'utf8')) : [],
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
}

test('the token goes to api.anthropic.com alone, never into the output or a saved answer', () => {
  const r = run({ login: { accessToken: SECRET }, args: (dir) => ['--save', path.join(dir, 'saved')] })
  assert.equal(r.code, 0, r.out)
  assert.equal(r.asked.length, 3)
  for (const a of r.asked) {
    assert.equal(new URL(a.url).origin, 'https://api.anthropic.com')
    assert.equal(a.redirect, 'manual')
    assert.equal(a.auth, `Bearer ${SECRET}`)
  }
  assert.equal(r.saved.length, 3)
  for (const text of [r.out, ...r.saved]) assert.ok(!text.includes(SECRET))
})

test('an answer without bars is exit 1; a refused login or no answer is exit 2, the token unsaid', () => {
  const login = { accessToken: SECRET }
  assert.equal(run({ login, body: {} }).code, 1)
  assert.equal(run({ login, status: 400 }).code, 1)
  assert.equal(run({ login, status: 401, body: {} }).code, 2)
  const dead = run({ login, status: 0 })
  assert.equal(dead.code, 2)
  assert.ok(!dead.out.includes(SECRET))
})

test('no, an expired or a damaged login, or no folder to save to: exit 2 and nothing asked', () => {
  const good = { accessToken: SECRET }
  const cases = {
    'no login': {},
    expired: { login: { ...good, expiresAt: 1 } },
    damaged: { login: { accessToken: `${SECRET}\n123` } },
    'no folder': { login: good, args: () => ['--save'] },
    'a file': { login: good, args: (dir) => ['--save', path.join(dir, '.credentials.json')] },
  }
  for (const [name, c] of Object.entries(cases)) {
    const r = run(c)
    assert.equal(r.code, 2, `${name}: ${r.out}`)
    assert.deepEqual(r.asked, [], name)
    assert.ok(!r.out.includes(SECRET), name)
  }
})
