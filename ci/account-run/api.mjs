// The account API for the account run (#1006): a fake of the website's account server (`server/`)
// that keeps its contract (`server/shared/auth-contract.ts`, the routes of `server/src/app.ts`,
// `sync.ts`, `password-reset.ts`, `email-confirm.ts`, `premium.ts`) for what the app calls, in
// memory, on 127.0.0.1 only. The CI has no access to the site's private repository, so this stands
// in for it; what it leaves out is said where it matters (no rate limits, no lockout, no
// two-factor, no providers, no admin).
//
// Mail goes to a sink instead of a mail provider: every mail is a line of `<out>/mail.jsonl`
// ({to, subject, text}), as the server's own text has it (the confirmation link, the reset code).
// Every request is a line of `<out>/api.jsonl` ({method, path, status, auth}), never a body.
// The ticket is signed with a throwaway Ed25519 key made at the start; its public key, as the app's
// debug build takes it (`MANIFOLD_AUTH_PUBKEY`: the SPKI PEM in base64), goes to `<out>/pubkey.b64`.
//
//   node api.mjs <port> <out>
import { createServer } from 'node:http'
import { appendFileSync, writeFileSync } from 'node:fs'
import { createHash, generateKeyPairSync, randomBytes, randomInt, sign, timingSafeEqual } from 'node:crypto'

const [port, out] = [Number(process.argv[2]), process.argv[3]]

// The server's numbers (service.ts, sessions.ts, password-reset.ts, email-confirm.ts).
const SESSION_TTL_MS = 90 * 24 * 3_600_000
const TICKET_TTL_MS = 6 * 3_600_000
const REAUTH_WINDOW_MS = 300_000
const RESET_CODE_TTL_MS = 15 * 60_000
const RESET_MAX_ATTEMPTS = 5
const CONFIRM_TTL_MS = 7 * 24 * 3_600_000
const SYNC_MAX = 640 * 1024
// auth-contract.ts
const PASSWORD_MIN = 10
const PASSWORD_MAX = 128

const { privateKey, publicKey } = generateKeyPairSync('ed25519')
writeFileSync(`${out}/pubkey.b64`,
  Buffer.from(publicKey.export({ type: 'spki', format: 'pem' })).toString('base64'))

const users = new Map() // id → {id, email, password, username, confirmedAt, createdAt}
const sessions = new Map() // token hash → {uid, expiresAt, passwordAt, revoked, chain}
const vaults = new Map() // uid → {envelope, rev}
const resets = new Map() // uid → {code, expiresAt, attempts}
const confirms = new Map() // token hash → {uid, expiresAt}
let nextUser = 1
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

// createSession: `password` stamps the re-proof time the delete and the reset read.
function createSession(u, password = true, chain = nextChain++) {
  const t = token()
  const expiresAt = now() + SESSION_TTL_MS
  sessions.set(hash(t), { uid: u.id, expiresAt, passwordAt: password ? now() : null, revoked: false, chain })
  return success(u, t, expiresAt)
}

function sessionOf(req) {
  const m = /^Bearer (.+)$/.exec(req.headers.authorization ?? '')
  if (!m) return null
  const s = sessions.get(hash(m[1]))
  if (!s || s.revoked || s.expiresAt <= now() || !users.has(s.uid)) return null
  return s
}

const revokeUser = (uid) => { for (const s of sessions.values()) if (s.uid === uid) s.revoked = true }

function sendConfirmation(u, base) {
  const t = token()
  confirms.set(hash(t), { uid: u.id, expiresAt: now() + CONFIRM_TTL_MS })
  // email-confirm.ts confirmMail
  mail(u.email, 'Confirm your Manifold address',
    `Confirm the address of your Manifold account:\n\n${base}/v1/email/confirm?t=${t}\n\n` +
    'The link works for 7 days. If you did not make this account, ignore this mail.\n\nManifold')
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
    const u = { id: nextUser++, email, password: b.password, username: b.username ?? null, confirmedAt: null, createdAt: now() }
    users.set(u.id, u)
    const body = createSession(u)
    setImmediate(() => sendConfirmation(u, base))
    return [200, body]
  },

  'POST /v1/login': (b) => {
    if (!b || !isStr(b.email) || !isStr(b.password)) return [400, { error: 'invalid-request' }]
    const u = userByEmail(normalizeEmail(b.email))
    if (!u || !passwordOk(b.password) || !same(hash(b.password), hash(u.password))) {
      return [401, { error: 'invalid-credentials' }]
    }
    return [200, createSession(u)]
  },

  // service.ts refresh: a new token for the old one (#417), the re-proof time carried forward.
  'POST /v1/refresh': (_b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    s.revoked = true
    const u = users.get(s.uid)
    const body = createSession(u, false, s.chain)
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

  'POST /v1/sync/reset': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (s.passwordAt === null || now() - s.passwordAt > REAUTH_WINDOW_MS) return [403, { error: 'reauth-required' }]
    if (!b || typeof b.envelope !== 'string') return [400, { error: 'invalid-request' }]
    if (!users.get(s.uid).confirmedAt) return [403, { error: 'email-unconfirmed' }]
    const rev = (vaults.get(s.uid)?.rev ?? 0) + 1
    vaults.set(s.uid, { envelope: b.envelope, rev })
    return [200, { rev }]
  },

  // app.ts /v1/account/delete: behind a fresh password proof, the address typed to confirm.
  'POST /v1/account/delete': (b, req) => {
    const s = sessionOf(req)
    if (!s) return [401, { error: 'unauthorized' }]
    if (s.passwordAt === null || now() - s.passwordAt > REAUTH_WINDOW_MS) return [403, { error: 'reauth-required' }]
    const u = users.get(s.uid)
    if (!b || !isStr(b.email) || normalizeEmail(b.email) !== u.email) return [400, { error: 'invalid-request' }]
    revokeUser(u.id)
    users.delete(u.id)
    vaults.delete(u.id)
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
      setImmediate(() => mail(u.email, 'Your Manifold password reset code', [
        'Hi!', '', 'Here is the code to set a new Manifold password:', '', `    ${code}`, '',
        'Enter it in Manifold. It is valid for 15 minutes.', '',
        'If you did not ask for this, ignore this mail: your password stays as it is.', '', 'Manifold',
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
    u.password = b.password
    u.confirmedAt ??= now()
    revokeUser(u.id)
    return [200, createSession(u)]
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
  if (!u || !same(hash(form.get('password') ?? ''), hash(u.password))) return [400, 'Not confirmed.']
  u.confirmedAt ??= now()
  confirms.delete(hash(form.get('t')))
  return [200, 'Your address is confirmed.']
}

createServer((req, res) => {
  const chunks = []
  let size = 0
  req.on('data', (c) => { size += c.length; if (size <= 768 * 1024) chunks.push(c) })
  req.on('end', () => {
    const url = new URL(req.url, `http://127.0.0.1:${port}`)
    const base = `http://127.0.0.1:${port}`
    const raw = Buffer.concat(chunks).toString('utf8')
    let status, body, type = 'application/json'
    try {
      if (url.pathname === '/v1/email/confirm' && req.method === 'GET') {
        [status, body, type] = [200, confirmPage(url.searchParams.get('t') ?? ''), 'text/html']
      } else if (url.pathname === '/v1/email/confirm' && req.method === 'POST') {
        [status, body] = confirmPost(new URLSearchParams(raw))
        type = 'text/plain'
      } else {
        const route = routes[`${req.method} ${url.pathname}`]
        if (!route) {
          // A route the site does not have (as /v1/sync/memory on its main): Fastify's 404.
          [status, body] = [404, { message: `Route ${req.method}:${url.pathname} not found`, error: 'Not Found', statusCode: 404 }]
        } else {
          let parsed = null
          if (raw) {
            try { parsed = JSON.parse(raw) } catch { parsed = undefined }
          }
          [status, body] = parsed === undefined ? [400, { error: 'invalid-request' }] : route(parsed, req, base)
        }
      }
    } catch (e) {
      [status, body] = [500, { error: 'internal' }]
      console.error(e)
    }
    appendFileSync(`${out}/api.jsonl`, JSON.stringify({
      at: now(), method: req.method, path: url.pathname, status, auth: !!req.headers.authorization,
    }) + '\n')
    res.writeHead(status, { 'content-type': type })
    res.end(typeof body === 'string' ? body : JSON.stringify(body))
  })
}).listen(port, '127.0.0.1', () => console.log(`account api on 127.0.0.1:${port}`))
