// The account API for the account run (#1006): a fake of the website's account server (`server/`)
// that keeps its contract (`server/shared/auth-contract.ts`, the routes of `server/src/app.ts`,
// `account-routes.ts`, `sync.ts`, `password-reset.ts`, `email-confirm.ts`, `premium.ts`) for what
// the app calls, in memory, on 127.0.0.1 only. The CI has no access to the site's private
// repository, so this stands in for it; what it leaves out is said where it matters (no rate
// limits, no two-factor, no providers, no change of a password, no admin).
//
// Mail goes to a sink instead of a mail provider: every mail is a line of `<out>/mail.jsonl`
// ({to, subject, text}), as the server's own text has it (the confirmation link, the reset code).
// Every request is a line of `<out>/api.jsonl` ({method, path, status, auth}), never a body;
// `unknown` marks one this API has no route for.
// The ticket is signed with a throwaway Ed25519 key made at the start; its public key, as the app's
// debug build takes it (`TRUNKR_AUTH_PUBKEY`: the SPKI PEM in base64), goes to `<out>/pubkey.b64`.
//
//   node api.mjs <port> <out>
import { createServer } from 'node:http'
import { appendFileSync, writeFileSync } from 'node:fs'
import { createHash, generateKeyPairSync, randomBytes, randomInt, sign, timingSafeEqual } from 'node:crypto'

const [port, out] = [Number(process.argv[2]), process.argv[3]]

// The server's numbers (service.ts, sessions.ts, lockout.ts, sync.ts, password-reset.ts, email-confirm.ts).
const SESSION_TTL_MS = 90 * 24 * 3_600_000
const TICKET_TTL_MS = 6 * 3_600_000
const REAUTH_WINDOW_MS = 300_000
const RESET_CODE_TTL_MS = 15 * 60_000
const RESET_MAX_ATTEMPTS = 5
const CONFIRM_TTL_MS = 7 * 24 * 3_600_000
const SYNC_MAX = 640 * 1024
const MEMORY_MAX = 4 * 1024 * 1024
const DEVICE_NAME_MAX = 64
const LOCKOUT_THRESHOLD = 5
const LOCKOUT_BASE_MS = 60_000
const LOCKOUT_CAP_MS = 3_600_000
// auth-contract.ts
const PASSWORD_MIN = 10
const PASSWORD_MAX = 128

const { privateKey, publicKey } = generateKeyPairSync('ed25519')
writeFileSync(`${out}/pubkey.b64`,
  Buffer.from(publicKey.export({ type: 'spki', format: 'pem' })).toString('base64'))

const users = new Map() // id → {id, email, password, username, confirmedAt, createdAt, failed, lockedUntil}
const sessions = new Map() // token hash → {id, uid, expiresAt, passwordAt, revoked, chain, device, lastUsedAt}
const vaults = new Map() // uid → {envelope, rev}
const notes = new Map() // uid → {envelope (null: emptied by a reset), rev}
const resets = new Map() // uid → {code, expiresAt, attempts}
const confirms = new Map() // token hash → {uid, expiresAt}
let nextUser = 1
let nextSession = 1
let nextChain = 1

const hash = (s) => createHash('sha256').update(s).digest('hex')
const token = () => randomBytes(32).toString('base64url')
const now = () => Date.now()
const normalizeEmail = (raw) => raw.trim().toLowerCase()
const isValidEmail = (e) => e.length <= 254 && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(e)
  && !/[\u0000-\u001f\u007f-\u009f؜​-‏‪-‮⁠⁦-⁩﻿]/.test(e)
const passwordOk = (p) => typeof p === 'string' && p.length >= PASSWORD_MIN && p.length <= PASSWORD_MAX
const isStr = (v) => typeof v === 'string'
const same = (a, b) => a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b))
const userByEmail = (email) => [...users.values()].find((u) => u.email === email)

function mail(to, subject, text) {
  appendFileSync(`${out}/mail.jsonl`, JSON.stringify({ to, subject, text }) + '\n')
}

function ticket(u, at) {
  const body = Buffer.from(JSON.stringify({ sub: u.id, email: u.email, iat: at, exp: at + TICKET_TTL_MS }))
  return `${body.toString('base64url')}.${sign(null, body, privateKey).toString('base64url')}`
}

// premium.ts while the alpha runs (no ALPHA_ENDS_AT): every account has it.
const premium = (u) => ({ active: true, until: null, source: 'alpha', ...(u.confirmedAt ? {} : { confirmToKeep: true }) })

function success(u, sessionToken, expiresAt) {
  return {
    session: { token: sessionToken, expiresAt }, ticket: ticket(u, now()), premium: premium(u),
    user: {
      email: u.email, username: u.username, leaderboardHidden: false, totpEnabled: false,
      hasPassword: true, emailConfirmed: u.confirmedAt !== null,
    },
  }
}

// sessions.ts deviceName: the name the app sends for its device, fit to show; anything else is null.
function deviceName(v) {
  if (!isStr(v)) return null
  const name = Array.from(v.replace(/[\u0000-\u001f\u007f-\u009f]/g, '').trim()).slice(0, DEVICE_NAME_MAX).join('').trim()
  return name === '' ? null : name
}

// createSession: `password` stamps the re-proof time the delete and the reset read.
function createSession(u, device, password = true, chain = nextChain++) {
  const t = token()
  const expiresAt = now() + SESSION_TTL_MS
  sessions.set(hash(t), {
    id: nextSession++, uid: u.id, expiresAt, passwordAt: password ? now() : null, revoked: false, chain,
    device, lastUsedAt: now(),
  })
  return success(u, t, expiresAt)
}

// service.ts login: whether `password` is the account's. The fifth wrong one in a row locks the
// account for a minute, each further one twice as long, an hour at most, and a locked one is
// answered as a wrong password. The confirmation page counts on the same account.
function rightPassword(u, password) {
  if (u.lockedUntil > now()) return false
  if (isStr(password) && same(hash(password), hash(u.password))) {
    Object.assign(u, { failed: 0, lockedUntil: 0 })
    return true
  }
  u.failed++
  if (u.failed >= LOCKOUT_THRESHOLD) {
    u.lockedUntil = now() + Math.min(LOCKOUT_BASE_MS * 2 ** (u.failed - LOCKOUT_THRESHOLD), LOCKOUT_CAP_MS)
  }
  return false
}

function sessionOf(req) {
  const m = /^Bearer (.+)$/.exec(req.headers.authorization ?? '')
  if (!m) return null
  const s = sessions.get(hash(m[1]))
  if (!s || s.revoked || s.expiresAt <= now() || !users.has(s.uid)) return null
  return s
}

const freshProof = (s) => s.passwordAt !== null && now() - s.passwordAt <= REAUTH_WINDOW_MS

const revokeUser = (uid) => { for (const s of sessions.values()) if (s.uid === uid) s.revoked = true }

function sendConfirmation(u, base) {
  const t = token()
  confirms.set(hash(t), { uid: u.id, expiresAt: now() + CONFIRM_TTL_MS })
  // email-confirm.ts confirmMail
  mail(u.email, 'Confirm your Trunkr address',
    `Confirm the address of your Trunkr account:\n\n${base}/v1/email/confirm?t=${t}\n\n` +
    'The link works for 7 days. If you did not make this account, ignore this mail.\n\nTrunkr')
}

const routes = {
  // service.ts register: the account at once, unconfirmed; the link goes out after the answer.
  'POST /v1/register': (b, req, base) => {
    if (!b || !isStr(b.email) || !isStr(b.password) || (b.username !== undefined && !isStr(b.username))) {
      return [400, { error: 'invalid-request' }]
    }
    const email = normalizeEmail(b.email)
    if (!isValidEmail(email) || !passwordOk(b.password)
      || (b.username !== undefined && !/^[A-Za-z0-9_-]{3,20}$/.test(b.username))) {
      return [400, { error: 'registration-failed' }]
    }
    if (b.username !== undefined
      && [...users.values()].some((u) => u.username?.toLowerCase() === b.username.toLowerCase())) {
      return [409, { error: 'username-taken' }]
    }
    if (userByEmail(email)) return [400, { error: 'registration-failed' }]
    const u = {
      id: nextUser++, email, password: b.password, username: b.username ?? null, confirmedAt: null, createdAt: now(),
      failed: 0, lockedUntil: 0,
    }
    users.set(u.id, u)
    const body = createSession(u, deviceName(b.device))
    setImmediate(() => sendConfirmation(u, base))
    return [200, body]
  },

  'POST /v1/login': (b) => {
    if (!b || !isStr(b.email) || !isStr(b.password)) return [400, { error: 'invalid-request' }]
    const u = userByEmail(normalizeEmail(b.email))
    if (!u || !rightPassword(u, b.password)) return [401, { error: 'invalid-credentials' }]
    return [200, createSession(u, deviceName(b.device))]
  },

  // service.ts refresh: a new token for the old one (#417), the re-proof time and the device's name
  // carried forward.
  'POST /v1/refresh': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    s.revoked = true
    const u = users.get(s.uid)
    const body = createSession(u, deviceName(b?.device) ?? s.device, false, s.chain)
    sessions.get(hash(body.session.token)).passwordAt = s.passwordAt
    return [200, body]
  },

  // service.ts logout: the token and its chain; idempotent.
  'POST /v1/logout': (_b, req) => {
    if (!/^Bearer /.test(req.headers.authorization ?? '')) return [401, { error: 'unauthorized' }]
    const s = sessionOf(req)
    if (s) for (const o of sessions.values()) if (o.chain === s.chain) o.revoked = true
    return [200, { ok: true }]
  },

  'GET /v1/profile': (_b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    const u = users.get(s.uid)
    return [200, { email: u.email, username: u.username, leaderboardHidden: false, totpEnabled: false, premium: premium(u) }]
  },

  'POST /v1/profile': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (!b || (b.username === undefined && b.leaderboardHidden === undefined)
      || (b.username !== undefined && !(isStr(b.username) && /^[A-Za-z0-9_-]{3,20}$/.test(b.username)))) {
      return [400, { error: 'invalid-request' }]
    }
    if (b.username !== undefined) users.get(s.uid).username = b.username
    return [200, { ok: true }]
  },

  // The site has no providers set up here.
  'GET /v1/oauth/providers': () => [200, { providers: [] }],

  // account-routes.ts: the ways in and the devices.
  'GET /v1/account/methods': (_b, req) =>
    sessionOf(req) ? [200, { password: true, providers: [] }] : [401, { error: 'unauthorized' }],

  // One row per device, the last used first.
  'GET /v1/sessions': (_b, req) => {
    const own = sessionOf(req)
    if (!own) return [401, { error: 'unauthorized' }]
    const rows = [...sessions.values()].filter((s) => s.uid === own.uid && !s.revoked && s.expiresAt > now())
      .sort((a, b) => b.lastUsedAt - a.lastUsedAt || b.id - a.id)
      .map((s) => ({ id: s.id, device: s.device, lastUsedAt: s.lastUsedAt, current: s.id === own.id }))
    return [200, { sessions: rows }]
  },

  // Signs one device out, with what its refreshes made since the list was read; never the caller's.
  'POST /v1/sessions/:id/revoke': (_b, req, _base, id) => {
    const own = sessionOf(req)
    if (!own) return [401, { error: 'unauthorized' }]
    const s = [...sessions.values()].find((o) => o.id === Number(id) && o.uid === own.uid)
    if (!/^[1-9][0-9]*$/.test(id) || s?.chain === own.chain) return [400, { error: 'invalid-request' }]
    if (!s) return [404, { error: 'not-found' }]
    for (const o of sessions.values()) if (o.chain === s.chain) o.revoked = true
    return [200, { ok: true }]
  },

  'POST /v1/sessions/revoke-others': (_b, req) => {
    const own = sessionOf(req)
    if (!own) return [401, { error: 'unauthorized' }]
    for (const s of sessions.values()) if (s.uid === own.uid && s.id !== own.id) s.revoked = true
    return [200, { ok: true }]
  },

  // sync.ts: a blob with optimistic concurrency, never read.
  'GET /v1/sync': (_b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    const v = vaults.get(s.uid)
    return v ? [200, v] : [404, { error: 'not-found' }]
  },

  'PUT /v1/sync': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (!b || !Number.isInteger(b.baseRev) || typeof b.envelope !== 'string') return [400, { error: 'invalid-request' }]
    if (b.envelope.length > SYNC_MAX) return [413, { error: 'payload-too-large' }]
    if (!users.get(s.uid).confirmedAt) return [403, { error: 'email-unconfirmed' }]
    const cur = vaults.get(s.uid)
    if (!cur) {
      if (b.baseRev !== 0) return [409, { error: 'sync-conflict' }]
      vaults.set(s.uid, { envelope: b.envelope, rev: 1 })
      return [200, { rev: 1 }]
    }
    if (b.baseRev !== cur.rev) return [409, { error: 'sync-conflict', current: cur }]
    vaults.set(s.uid, { envelope: b.envelope, rev: cur.rev + 1 })
    return [200, { rev: cur.rev + 1 }]
  },

  // The memory notes beside it: the same lock, a 404 with a word of its own for none.
  'GET /v1/sync/memory': (_b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    const n = notes.get(s.uid)
    return n ? [200, n] : [404, { error: 'no-notes' }]
  },

  'PUT /v1/sync/memory': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (!b || !Number.isInteger(b.baseRev) || !isStr(b.envelope)) return [400, { error: 'invalid-request' }]
    if (b.envelope.length > MEMORY_MAX) return [413, { error: 'payload-too-large' }]
    if (!users.get(s.uid).confirmedAt) return [403, { error: 'email-unconfirmed' }]
    const cur = notes.get(s.uid) ?? null
    if (b.baseRev !== (cur?.rev ?? 0)) return [409, { error: 'sync-conflict', current: cur }]
    notes.set(s.uid, { envelope: b.envelope, rev: b.baseRev + 1 })
    return [200, { rev: b.baseRev + 1 }]
  },

  // `memory`: the notes' empty envelope under the new vault; notes under the old one go either way.
  'POST /v1/sync/reset': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (!freshProof(s)) return [403, { error: 'reauth-required' }]
    if (!b || !isStr(b.envelope) || (b.memory !== undefined && !isStr(b.memory))) {
      return [400, { error: 'invalid-request' }]
    }
    if (b.envelope.length > SYNC_MAX) return [413, { error: 'payload-too-large' }]
    if (!users.get(s.uid).confirmedAt) return [403, { error: 'email-unconfirmed' }]
    const rev = (vaults.get(s.uid)?.rev ?? 0) + 1
    vaults.set(s.uid, { envelope: b.envelope, rev })
    const old = notes.get(s.uid)
    if (old || b.memory !== undefined) notes.set(s.uid, { envelope: b.memory ?? null, rev: (old?.rev ?? 0) + 1 })
    return [200, { rev }]
  },

  // app.ts /v1/account/delete: behind a fresh password proof, the address typed to confirm.
  'POST /v1/account/delete': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (!freshProof(s)) return [403, { error: 'reauth-required' }]
    const u = users.get(s.uid)
    if (!b || !isStr(b.email) || normalizeEmail(b.email) !== u.email) return [400, { error: 'invalid-request' }]
    revokeUser(u.id)
    users.delete(u.id)
    vaults.delete(u.id)
    notes.delete(u.id)
    resets.delete(u.id)
    return [200, { ok: true }]
  },

  // password-reset.ts: always 200 {}, the code by mail.
  'POST /v1/password/forgot': (b) => {
    const email = normalizeEmail(isStr(b?.email) ? b.email : '')
    if (!isValidEmail(email)) return [400, { error: 'invalid-request' }]
    const u = userByEmail(email)
    if (u) {
      const code = String(randomInt(0, 1_000_000)).padStart(6, '0')
      resets.set(u.id, { code, expiresAt: now() + RESET_CODE_TTL_MS, attempts: 0 })
      setImmediate(() => mail(u.email, 'Your Trunkr password reset code', [
        'Hi!', '', 'Here is the code to set a new Trunkr password:', '', `    ${code}`, '',
        'Enter it in Trunkr. It is valid for 15 minutes.', '',
        'If you did not ask for this, ignore this mail: your password stays as it is.', '', 'Trunkr',
      ].join('\n')))
    }
    return [200, {}]
  },

  // password-reset.ts resetPassword: confirms the address, ends every session, then signs in.
  'POST /v1/password/reset': (b) => {
    if (!b || !isStr(b.email) || !isStr(b.code) || !isStr(b.password) || b.code.length > 64) {
      return [400, { error: 'invalid-request' }]
    }
    if (!passwordOk(b.password)) return [400, { error: 'invalid-request' }]
    const code = b.code.replace(/[\s-]/g, '')
    const u = userByEmail(normalizeEmail(b.email))
    const r = u && resets.get(u.id)
    if (!/^[0-9]{6}$/.test(code) || !r || r.expiresAt <= now() || r.attempts >= RESET_MAX_ATTEMPTS) {
      return [401, { error: 'invalid-code' }]
    }
    r.attempts++
    if (!same(code, r.code)) return [401, { error: 'invalid-code' }]
    resets.delete(u.id)
    Object.assign(u, { password: b.password, failed: 0, lockedUntil: 0 })
    u.confirmedAt ??= now()
    revokeUser(u.id)
    return [200, createSession(u, deviceName(b.device))]
  },

  'POST /v1/email/resend': (_b, req, base) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    const u = users.get(s.uid)
    if (u.confirmedAt) return [200, { sent: false }]
    sendConfirmation(u, base)
    return [200, { sent: true }]
  },
}

// email-confirm.ts: the link opens a page whose form asks for the account's password; the token
// alone confirms nothing.
function confirmPage(t) {
  return `<!doctype html><form method="post" action="/v1/email/confirm"><input type="hidden" name="t" value="${t.replace(/[^A-Za-z0-9_-]/g, '')}">` +
    '<input type="password" name="password"><button>Confirm</button></form>'
}

function confirmPost(form) {
  const c = confirms.get(hash(form.get('t') ?? ''))
  const u = c && c.expiresAt > now() && users.get(c.uid)
  if (!u) return [400, 'This link has expired.']
  if (!rightPassword(u, form.get('password') ?? '')) return [401, 'Wrong password. Try again.']
  u.confirmedAt ??= now()
  confirms.delete(hash(form.get('t')))
  return [200, 'Your address is confirmed.']
}

createServer((req, res) => {
  const chunks = []
  let size = 0
  req.on('data', (c) => { size += c.length; if (size <= MEMORY_MAX + 64 * 1024) chunks.push(c) })
  req.on('end', () => {
    const url = new URL(req.url, `http://127.0.0.1:${port}`)
    const base = `http://127.0.0.1:${port}`
    const raw = Buffer.concat(chunks).toString('utf8')
    let status, body, type = 'application/json', unknown
    try {
      if (url.pathname === '/v1/email/confirm' && req.method === 'GET') {
        [status, body, type] = [200, confirmPage(url.searchParams.get('t') ?? ''), 'text/html']
      } else if (url.pathname === '/v1/email/confirm' && req.method === 'POST') {
        [status, body] = confirmPost(new URLSearchParams(raw))
        type = 'text/plain'
      } else {
        const id = /^\/v1\/sessions\/([^/]+)\/revoke$/.exec(url.pathname)?.[1]
        const route = routes[`${req.method} ${id === undefined ? url.pathname : '/v1/sessions/:id/revoke'}`]
        // Fastify reads a chunked body as one even when nothing comes, and takes none without a type.
        const typeless = req.headers['content-type'] === undefined
          && (raw !== '' || req.headers['transfer-encoding'] !== undefined)
        if (!route) {
          [status, body, unknown] = [404, { error: 'not-found' }, true]
        } else if (req.method !== 'GET' && typeless) {
          [status, body] = [400, { error: 'invalid-request' }]
        } else {
          let parsed = null
          if (raw) {
            try { parsed = JSON.parse(raw) } catch { parsed = undefined }
          }
          [status, body] = parsed === undefined ? [400, { error: 'invalid-request' }] : route(parsed, req, base, id)
        }
      }
    } catch (e) {
      [status, body] = [500, { error: 'internal' }]
      console.error(e)
    }
    appendFileSync(`${out}/api.jsonl`, JSON.stringify({
      at: now(), method: req.method, path: url.pathname, status, auth: !!req.headers.authorization, unknown,
    }) + '\n')
    res.writeHead(status, { 'content-type': type })
    res.end(typeof body === 'string' ? body : JSON.stringify(body))
  })
}).listen(port, '127.0.0.1', () => console.log(`account api on 127.0.0.1:${port}`))
