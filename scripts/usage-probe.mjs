#!/usr/bin/env node
// Asks Claude's usage endpoint as the Pulse hook does, with a real login (#728): the user runs it
// by hand before a release, sessions and CI never do. Three requests: the hook's own URL, Claude
// Code's (`&skip_spend=1`) and the bare one. For each it prints the HTTP status, which blocks the
// answer has and what the account card would show, counted as the hook does
// (crates/pulse/src/hook/usage.rs).
//
//   node scripts/usage-probe.mjs [<Claude config folder>] [--save <folder>]
//
// The folder defaults to CLAUDE_CONFIG_DIR, else ~/.claude; a login account of Trunkr has its own
// in the app's home folder (`HOME_DIR` in crates/core/src/names.rs), under claude-profiles/<id>.
// The token goes only to api.anthropic.com and is never printed. `--save` writes each answer as
// `<variant>.json` there (usage figures, no secret), to become a test's recorded answer: look for
// account ids in it first, `scripts/` goes public.
//
// Exit 0: the hook's URL answers with usage. Exit 1: it answers without. Exit 2: this could not
// tell (no, a damaged, an expired or a refused login, no answer, no folder to save to).
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { stored } from '../ci/names.mjs'

const HOOK = fs.readFileSync(new URL('../crates/pulse/src/hook/usage.rs', import.meta.url), 'utf8')
const URL_OF_HOOK = /^pub const URL: &str = "(.*)";/m.exec(HOOK)[1]

export const VARIANTS = [
  ['hook', URL_OF_HOOK],
  ['claude-code', `${URL_OF_HOOK}&skip_spend=1`],
  ['bare', URL_OF_HOOK.split('?')[0]],
]

// The limits the hook keeps of an answer, by name: whatever has a number.
const limits = (j) =>
  Object.keys(j).filter((k) => /^[a-z0-9_]{1,40}$/.test(k) && Number.isFinite(j[k]?.utilization)).slice(0, 12)

// How many limit resets the account can still use.
function resetsLeft(block, now) {
  if (block?.eligible !== true || !Array.isArray(block.grants)) return 0
  const left = block.grants.filter((g) => g && g.paused !== true && !(Date.parse(g.ends_at) <= now))
  const counts = left.map((g) => g.resets_left).filter((n) => Number.isInteger(n) && n >= 1 && n <= 1000)
  return counts.slice(0, 8).reduce((sum, n) => sum + n, 0)
}

// One answer as the card would read it. Pure.
export function summary(status, body, now) {
  const j = body && typeof body === 'object' && !Array.isArray(body) ? body : null
  const bars = j ? limits(j) : []
  return {
    status,
    keys: j ? Object.keys(j).sort() : [],
    // As a bar, not as a block: the card shows it only with a number in it.
    extraUsage: bars.includes('extra_usage'),
    resetsBlock: !!j && j.cedar_ember != null,
    bars: bars.length,
    // An answer without a limit is none for the hook.
    resets: bars.length ? resetsLeft(j.cedar_ember, now) : 0,
  }
}

// What the three answers say about #728's open points. Pure.
export function verdict(byName) {
  const h = byName.hook
  const cc = byName['claude-code']
  const lines = [
    `${h.status === 200 && h.bars > 0 ? 'ok  ' : 'FAIL'} the hook's request answers with usage bars (HTTP ${h.status})`,
    `${h.resetsBlock ? 'ok  ' : 'info'} the hook's answer has ${h.resetsBlock ? 'the' : 'no'} limit resets block (cedar_ember)`,
  ]
  if (h.extraUsage && cc.status === 200) {
    const drops = !cc.extraUsage
    lines.push(`info skip_spend=1 ${drops ? 'drops' : 'keeps'} extra_usage (#728 point 2: assumed it drops it)`)
  } else if (h.extraUsage) {
    lines.push(`info the skip_spend request got HTTP ${cc.status}: point 2 not answered`)
  } else {
    lines.push("info extra_usage not in the hook's answer: point 2 cannot be told from this account")
  }
  return { ok: h.status === 200 && h.bars > 0, unknown: h.status === 0 || h.status === 401, lines }
}

function token(folder) {
  let cred
  try {
    cred = JSON.parse(fs.readFileSync(path.join(folder, '.credentials.json'), 'utf8'))
  } catch {
    return { why: `no readable .credentials.json in ${folder}` }
  }
  const o = cred && cred.claudeAiOauth
  if (!o || typeof o.accessToken !== 'string' || !o.accessToken) return { why: 'no Claude login there' }
  if (typeof o.expiresAt === 'number' && o.expiresAt <= Date.now()) {
    return { why: 'the login has expired: run `claude` there once, then this again' }
  }
  // `fetch` quotes a header it refuses in its error, the token with it.
  if (!/^[\x21-\x7e]+$/.test(o.accessToken)) return { why: 'the login there is damaged: sign in again' }
  return { token: o.accessToken }
}

async function ask(url, bearer) {
  const res = await fetch(url, {
    headers: {
      authorization: `Bearer ${bearer}`,
      'anthropic-beta': 'oauth-2025-04-20',
      'anthropic-version': '2023-06-01',
      accept: 'application/json',
      'user-agent': stored('PULSE_DIR'),
    },
    // As the hook's https.request: a redirect is an answer, not followed.
    redirect: 'manual',
    signal: AbortSignal.timeout(10000),
  })
  const text = await res.text()
  let body = null
  try {
    body = JSON.parse(text)
  } catch {
    /* not JSON: summary reads it as none */
  }
  return { status: res.status, body }
}

async function main(argv) {
  const at = argv.indexOf('--save')
  const save = at >= 0 ? argv[at + 1] : null
  if (at >= 0 && !save) {
    console.error('--save needs a folder')
    return 2
  }
  const rest = argv.filter((_, i) => at < 0 || (i !== at && i !== at + 1))
  const folder = rest[0] || process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude')
  const t = token(folder)
  if (!t.token) {
    console.error(t.why)
    return 2
  }
  if (save) {
    try {
      fs.mkdirSync(save, { recursive: true })
    } catch (e) {
      console.error(`cannot save to ${save}: ${e.code}`)
      return 2
    }
  }
  const byName = {}
  for (const [name, url] of VARIANTS) {
    let r
    try {
      r = await ask(url, t.token)
    } catch (e) {
      r = { status: 0, body: null }
      console.error(`${name}: no answer (${e.cause?.code ?? e.name})`)
    }
    byName[name] = summary(r.status, r.body, Date.now())
    console.log(`${name.padEnd(12)} ${JSON.stringify(byName[name])}`)
    if (save && r.body != null) fs.writeFileSync(path.join(save, `${name}.json`), JSON.stringify(r.body, null, 2))
  }
  const v = verdict(byName)
  for (const line of v.lines) console.log(line)
  if (v.unknown) {
    console.error('no verdict: the login was refused or nothing answered')
    return 2
  }
  return v.ok ? 0 : 1
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2))
}
