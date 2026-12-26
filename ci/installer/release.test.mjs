// The release path's scripts (changelog.mjs, check-release-tag.mjs, publish-github-release.mjs),
// driven with fakes and against real temporary repositories. ci.yml runs it on every push:
//
//   node --test ci/installer/release.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createHash, generateKeyPairSync } from 'node:crypto'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { loadChangelog, NOTE_KINDS, ONBOARDING_RS, parseChangelog } from './changelog.mjs'
import { releaseTagProblem, versionFromTag } from './check-release-tag.mjs'
import { extractPublicKeyPems, readFeedManifest, tokenFields, verifyTokenWithPems } from './sign-release.mjs'
import {
  FEED_MANIFESTS,
  NOTE_KINDS as SECTION_KINDS,
  OLDER_MAC_FEED,
  inputProblem,
  manifestProblem,
  olderMacFeedProblem,
  publishRelease,
  renderReleaseNotes
} from './publish-github-release.mjs'

// The repository the app reads its releases from, by the one line that names it.
const REPO = /github\.com\/([\w-]+\/[\w-]+)\/releases\//.exec(readFileSync(new URL('../../crates/update/src/feed.rs', import.meta.url), 'utf8'))[1]

const rust = (body) => `use x;\n/// doc\npub const CHANGELOG: &[Release] = ${body};\n\nfn rest() { let a = 'c' as u8 + 1 >> 2; #[x] }\n`

// ---- changelog.mjs ----

test('the real CHANGELOG parses', () => {
  const log = loadChangelog()
  assert.ok(Array.isArray(log))
  // The coming release has no number until its bump writes it; a tag without its entry is refused.
  for (const r of log[0].version === '' ? log.slice(1) : log) assert.match(r.version, /^\d+\.\d+\.\d+$/)
  assert.match(readFileSync(ONBOARDING_RS, 'utf8'), /pub const CHANGELOG: &\[Release\] =/)
})

test('entries, kinds, bodies, escapes, comments and trailing commas', () => {
  const log = parseChangelog(rust(`&[
    // newest first
    Release {
        version: "0.59.0",
        notes: &[
            ReleaseNote { kind: NoteKind::Feature, title: "Tabs \\"pinned\\"", body: Some("Line one \\
                continues, caf\\u{e9}") },
            /* a block */ ReleaseNote { title: "A fix", kind: NoteKind::Fix, body: None, },
            ReleaseNote {
                kind: NoteKind::Fix,
                title: "Long",
                body: Some(
                    "a body rustfmt breaks",
                ),
            },
        ],
    },
    Release { version: "0.58.0", notes: &[] },
  ]`))
  assert.deepEqual(log, [
    {
      version: '0.59.0',
      notes: [
        { kind: 'feature', title: 'Tabs "pinned"', body: 'Line one continues, café' },
        { kind: 'fix', title: 'A fix' },
        { kind: 'fix', title: 'Long', body: 'a body rustfmt breaks' }
      ]
    },
    { version: '0.58.0', notes: [] }
  ])
})

test('anything outside the shape throws', () => {
  for (const bad of [
    '&[Release { version: r"0.1.0", notes: &[] }]',
    '&[Release { version: V, notes: &[] }]',
    '&[Release { version: "0.1.0" }]',
    '&[Release { version: "0.1.0", notes: &[], extra: "x" }]',
    '&[Release { version: "0.1.0", version: "0.1.0", notes: &[] }]',
    '&[Release { version: "0.1.0", notes: &[ReleaseNote { kind: NoteKind::Other, title: "t", body: None }] }]',
    '&[Release { version: "0.1.0", notes: &[ReleaseNote { kind: NoteKind::Fix, title: "t", body: Some(T) }] }]',
    '&[Release { version: "0.1.0", notes: &[] } Release { version: "0.2.0", notes: &[] }]',
    'some_fn()'
  ]) {
    assert.throws(() => parseChangelog(rust(bad)), undefined, bad)
  }
  assert.throws(() => parseChangelog('pub const OTHER: &[Release] = &[];'))
})

test('every CHANGELOG kind has a section on the public page', () => {
  assert.deepEqual([...SECTION_KINDS].sort(), Object.values(NOTE_KINDS).sort())
  const rs = readFileSync(ONBOARDING_RS, 'utf8')
  const variants = /pub enum NoteKind \{([^}]*)\}/.exec(rs)[1].replace(/\/\/[^\n]*/g, '').match(/\b[A-Z][A-Za-z]*\b/g)
  assert.deepEqual(variants.sort(), Object.keys(NOTE_KINDS).sort())
})

test('the manifests a release needs are the ones the clients read', () => {
  const feed = readFileSync(new URL('../../crates/update/src/feed.rs', import.meta.url), 'utf8')
  const read = [...feed.matchAll(/releases!\("latest\/download\/([a-z-]+\.yml)"\)/g)].map((m) => m[1])
  assert.deepEqual([...new Set(read)].sort(), [...FEED_MANIFESTS].sort())
})

// ---- sign-release.mjs ----

test('the signer accepts only the keys the client checks against', () => {
  const keysRs = readFileSync(new URL('../../crates/update/src/keys.rs', import.meta.url), 'utf8')
  const prod = /pub const PROD_UPDATE_PUBKEYS_PEM: \[&str; (\d+)\]/.exec(keysRs)
  const pems = extractPublicKeyPems(keysRs)
  assert.equal(pems.length, Number(prod[1]))
  // keys.rs's tests hold the account ticket's key: never one a release may be signed with.
  const all = [...keysRs.matchAll(/-----BEGIN PUBLIC KEY-----/g)].length
  assert.ok(all > pems.length, 'keys.rs still has a PEM outside PROD_UPDATE_PUBKEYS_PEM to tell apart')
  assert.deepEqual(extractPublicKeyPems(keysRs.replace('PROD_UPDATE_PUBKEYS_PEM: [', 'OTHER_PEM: [')), [])
})

// #413: the release's three steps, as the jobs run them. The build hands on two numbers, the job
// with the key signs them only in their one shape, and the token goes into the manifest only
// when it attests the installer beside it.
test('build, sign and publish pass on checked numbers and a token that fits the installer', () => {
  const { privateKey, publicKey } = generateKeyPairSync('ed25519')
  const a = artifacts()
  writeFileSync(a.manifest, a.text.replace(/^releaseSignature.*\n/m, ''))
  const outputs = join(a.dir, 'github-output')
  const run = (args, env = {}) => {
    writeFileSync(outputs, '')
    const r = spawnSync(process.execPath, [join(import.meta.dirname, 'sign-release.mjs'), ...args], {
      encoding: 'utf8',
      env: { ...process.env, GITHUB_OUTPUT: outputs, UPDATE_TEST_PUBKEY: publicKey.export({ type: 'spki', format: 'pem' }), ...env },
    })
    const lines = readFileSync(outputs, 'utf8').split('\n').filter(Boolean)
    return { ok: r.status === 0, stderr: r.stderr, out: Object.fromEntries(lines.map((l) => [l.slice(0, l.indexOf('=')), l.slice(l.indexOf('=') + 1)])) }
  }
  const build = run(['--fields', a.manifest])
  assert.ok(build.ok, build.stderr)
  assert.deepEqual(Object.keys(build.out), ['sha512', 'size'])
  const sign = (env) => run(['--token'], {
    UPDATE_SIGNING_KEY: privateKey.export({ type: 'pkcs8', format: 'pem' }),
    TAG: 'v0.58.0',
    RELEASE_SHA512: build.out.sha512,
    RELEASE_SIZE: build.out.size,
    ...env,
  })
  for (const bad of [{ RELEASE_SHA512: `${build.out.sha512}\ntoken=x` }, { RELEASE_SIZE: '15 ' }, { RELEASE_SIZE: '0' }, { TAG: 'v0.58' }, { UPDATE_SIGNING_KEY: '' }]) {
    const r = sign(bad)
    assert.equal(r.ok, false, JSON.stringify(bad))
    assert.deepEqual(r.out, {}, 'a refused token is no output')
  }
  const signed = sign({})
  assert.ok(signed.ok, signed.stderr)
  assert.match(signed.out.token, /^[\w-]+\.[\w-]+$/)
  // A token for another version or other bytes is refused, the right one goes in, and only once.
  assert.equal(run(['--append', a.manifest], { RELEASE_TOKEN: sign({ TAG: 'v0.58.1' }).out.token }).ok, false)
  const otherSize = sign({ RELEASE_SIZE: String(Number(build.out.size) + 1) })
  assert.ok(otherSize.ok, otherSize.stderr)
  assert.equal(run(['--append', a.manifest], { RELEASE_TOKEN: otherSize.out.token }).ok, false, 'a token for other bytes')
  const refused = sign({ RELEASE_SHA512: `${build.out.sha512}\n##[error]planted` })
  assert.ok(!refused.stderr.includes('planted'), 'a refused value is printed')
  assert.equal(run(['--append', a.manifest], { RELEASE_TOKEN: 'not a token' }).ok, false)
  const publish = run(['--append', a.manifest], { RELEASE_TOKEN: signed.out.token })
  assert.ok(publish.ok, publish.stderr)
  assert.ok(readFileSync(a.manifest, 'utf8').endsWith(`\nreleaseSignature: ${signed.out.token}\n`))
  assert.equal(run(['--append', a.manifest], { RELEASE_TOKEN: signed.out.token }).ok, false, 'signed twice')
})

// ---- check-release-tag.mjs ----

const LOG = [{ version: '0.58.0', notes: [] }]
const okGit = (args) => {
  if (args[0] === 'rev-parse') return { status: 0, stdout: args[3].startsWith('HEAD') ? 'aaaa\n' : 'bbbb\n' }
  return { status: 0, stdout: '' }
}

test('the tag guard', () => {
  assert.equal(versionFromTag(' v0.58.0 '), '0.58.0')
  assert.equal(versionFromTag('0.58.0'), null)
  const check = (tag, git = okGit, changelog = LOG) => releaseTagProblem({ tag, changelog, mainRef: 'origin/main', git })
  assert.equal(check('v0.58.0'), null)
  assert.match(check('release-1'), /not a release tag/)
  assert.match(check('v0.58.0-rc.1'), /prerelease/)
  assert.match(check('v0.59.0'), /no entry for 0\.59\.0/)
  assert.match(check('v0.58.0', (a) => (a[3]?.startsWith('HEAD') ? { status: 128, stdout: '' } : okGit(a))), /cannot resolve HEAD/)
  assert.match(check('v0.58.0', (a) => (a[3]?.startsWith('origin') ? { status: 1, stdout: '' } : okGit(a))), /not present/)
  assert.match(check('v0.58.0', (a) => (a[0] === 'merge-base' ? { status: 1, stdout: '' } : okGit(a))), /NOT reachable/)
  // git that cannot be spawned: no status, which the runner turns into 1.
  assert.match(check('v0.58.0', () => ({ status: 1, stdout: '' })), /cannot resolve HEAD/)
})

test('the tag guard against a real repository', () => {
  const dir = mkdtempSync(join(tmpdir(), 'release-tag-'))
  const git = (args) => {
    const r = spawnSync('git', ['-C', dir, '-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'commit.gpgsign=false', ...args], { encoding: 'utf8' })
    return { status: r.status ?? 1, stdout: r.stdout ?? '' }
  }
  assert.equal(git(['init', '-q', '-b', 'main']).status, 0)
  git(['commit', '-q', '--allow-empty', '-m', 'one'])
  git(['branch', 'feature'])
  git(['checkout', '-q', 'feature'])
  git(['commit', '-q', '--allow-empty', '-m', 'on a branch'])
  const check = () => releaseTagProblem({ tag: 'v0.58.0', changelog: LOG, mainRef: 'main', git })
  assert.match(check(), /NOT reachable from main/)
  git(['checkout', '-q', 'main'])
  assert.equal(check(), null)
})

// ---- publish-github-release.mjs ----

function artifacts(version = '0.58.0') {
  const dir = mkdtempSync(join(tmpdir(), 'release-pub-'))
  const exe = join(dir, `Trunkr-${version}-setup.exe`)
  const bytes = Buffer.from('installer bytes')
  writeFileSync(exe, bytes)
  writeFileSync(`${exe}.blockmap`, 'map')
  const sha512 = createHash('sha512').update(bytes).digest('base64')
  const manifest = join(dir, 'latest.yml')
  const text = `version: ${version}\nfiles:\n  - url: Trunkr-${version}-setup.exe\n    sha512: ${sha512}\n    size: ${bytes.length}\n` +
    `path: Trunkr-${version}-setup.exe\nsha512: ${sha512}\nreleaseDate: '2026-10-24T00:00:00.000Z'\nreleaseSignature: abc.def\n`
  writeFileSync(manifest, text)
  return { dir, exe, manifest, text, assets: [exe, `${exe}.blockmap`] }
}

test('the invocation and the manifest are checked before anything is sent', () => {
  const a = artifacts()
  const base = { tag: 'v0.58.0', repo: REPO, token: 't', manifestPath: a.manifest, assetPaths: a.assets }
  assert.equal(inputProblem(base), null)
  assert.match(inputProblem({ ...base, token: ' ' }), /RELEASES_REPO_TOKEN/)
  assert.match(inputProblem({ ...base, tag: 'v0.58.0-rc.1' }), /not a release tag/)
  assert.match(inputProblem({ ...base, repo: 'no slash' }), /RELEASES_REPO/)
  assert.match(inputProblem({ ...base, manifestPath: join(a.dir, 'feed.yml') }), /not a feed manifest/)
  assert.match(inputProblem({ ...base, manifestPath: join(a.dir, 'latest-mac.yml') }), /former name.* trunkr-mac\.yml/)
  assert.match(inputProblem({ ...base, assetPaths: [join(a.dir, 'a b.exe')] }), /rewrites/)
  assert.equal(manifestProblem({ manifestText: a.text, version: '0.58.0', assetPaths: a.assets }), null)
  assert.match(manifestProblem({ manifestText: a.text.replace(/^releaseSignature.*$/m, ''), version: '0.58.0', assetPaths: a.assets }), /unsigned/)
  assert.match(manifestProblem({ manifestText: a.text, version: '0.59.0', assetPaths: a.assets }), /is for 0\.58\.0/)
  assert.match(manifestProblem({ manifestText: a.text, version: '0.58.0', assetPaths: [`${a.exe}.blockmap`] }), /not among the files/)
  writeFileSync(a.exe, 'other bytes!!!!')
  assert.match(manifestProblem({ manifestText: a.text, version: '0.58.0', assetPaths: a.assets }), /sha512 .* does not match/)
})

// A Mac with the app under its former name reads latest-mac.yml of the Latest release and can
// install nothing but a dmg of its own name: it must find its own last feed there, still signed.
test('every release carries the older app\'s macOS feed, and never one that names this app', () => {
  assert.equal(basename(OLDER_MAC_FEED), 'latest-mac.yml')
  assert.ok(!FEED_MANIFESTS.includes('latest-mac.yml'))
  assert.equal(olderMacFeedProblem(OLDER_MAC_FEED), null)
  const text = readFileSync(OLDER_MAC_FEED, 'utf8')
  const token = /^releaseSignature: (.*)$/m.exec(text)[1]
  const { version, sha512, size } = readFeedManifest(text)
  assert.deepEqual(tokenFields(token), { version, sha512, size })
  const keys = readFileSync(new URL('../../crates/update/src/keys.rs', import.meta.url), 'utf8')
  assert.ok(verifyTokenWithPems(token, extractPublicKeyPems(keys)), 'signed with a key the clients know')

  const dir = mkdtempSync(join(tmpdir(), 'release-older-'))
  const other = join(dir, 'latest-mac.yml')
  assert.match(olderMacFeedProblem(other), /missing/)
  writeFileSync(other, text.replaceAll(/\S+\.dmg/g, 'Trunkr-0.70.0-universal.dmg'))
  assert.match(olderMacFeedProblem(other), /names Trunkr-0\.70\.0-universal\.dmg/)
  writeFileSync(other, text.replace(/^releaseSignature.*$/m, ''))
  assert.match(olderMacFeedProblem(other), /no releaseSignature/)
})

test('release notes come from the changelog, Windows and macOS downloads', () => {
  const notes = renderReleaseNotes('0.58.0', [{
    version: '0.58.0',
    notes: [{ kind: 'fix', title: 'A fix' }, { kind: 'feature', title: 'Native', body: 'Faster.' }]
  }])
  assert.match(notes, /### ✨ New\n\n- \*\*Native\.\*\* Faster\.\n\n### 🐛 Fixed\n\n- \*\*A fix\*\*/)
  assert.match(notes, /Trunkr-0\.58\.0-setup\.exe/)
  assert.match(notes, /Trunkr-0\.58\.0-universal\.dmg/)
  assert.doesNotMatch(notes, /AppImage|\.deb/)
  assert.match(renderReleaseNotes('0.58.0', [{ version: '0.58.0', notes: [] }]), /No user-facing changes/)
  assert.equal(renderReleaseNotes('0.59.0', LOG), null)
})

// A scripted `gh`: the release's assets live in `assets` (null = no release), Latest in `latest`.
// A release that exists is a pre-release unless `prerelease` says otherwise.
function fakeGh({ assets = null, latest = 'v0.57.0', createFails = false, prerelease = true } = {}) {
  const state = { assets, latest, calls: [], prerelease }
  const gh = (args) => {
    state.calls.push(args)
    const ok = (stdout = '') => ({ status: 0, stdout, stderr: '' })
    if (args[0] === 'api' && args[1].includes('/releases/tags/')) {
      return state.assets === null
        ? { status: 1, stdout: '', stderr: 'gh: Not Found (HTTP 404)' }
        : ok(JSON.stringify({ draft: false, prerelease: state.prerelease, names: state.assets }))
    }
    if (args[0] === 'api' && args[1].endsWith('/releases/latest')) {
      return state.latest === null ? { status: 1, stdout: '', stderr: 'gh: Not Found (HTTP 404)' } : ok(`${state.latest}\n`)
    }
    if (args[0] === 'release' && args[1] === 'create') {
      if (createFails) return { status: 1, stdout: '', stderr: 'already exists' }
      state.assets = []
      state.prerelease = args.includes('--prerelease')
      return ok()
    }
    if (args[0] === 'release' && args[1] === 'upload') {
      for (const p of args.slice(3).filter((x) => !x.startsWith('--') && x !== REPO)) {
        const name = basename(p)
        if (!state.assets.includes(name)) state.assets.push(name)
      }
      return ok()
    }
    if (args[0] === 'release' && args[1] === 'edit') {
      if (args.includes('--latest')) state.latest = args[2]
      if (args.includes('--prerelease=false')) state.prerelease = false
      return ok()
    }
    return { status: 1, stdout: '', stderr: `unexpected gh ${args.join(' ')}` }
  }
  return { gh, state }
}

const publish = (gh, a, version = '0.58.0', log = () => {}) => publishRelease({
  tag: `v${version}`, version, repo: REPO, manifestPath: a.manifest,
  assetPaths: a.assets, olderMacFeed: OLDER_MAC_FEED, notesFile: join(a.dir, 'notes.md'), gh, log
})

test('a Windows-only release stays a pre-release and names the by-hand promote', () => {
  const a = artifacts()
  const { gh, state } = fakeGh()
  const lines = []
  const result = publish(gh, a, '0.58.0', (l) => lines.push(l))
  assert.deepEqual(result, { latest: false, missing: ['latest-linux.yml', 'trunkr-mac.yml'] })
  assert.equal(state.prerelease, true)
  assert.equal(state.latest, 'v0.57.0')
  const uploads = state.calls.filter((c) => c[1] === 'upload')
    .map((c) => c.slice(3).filter((x) => !x.startsWith('--') && x !== REPO).map((p) => basename(p)))
  assert.deepEqual(uploads, [['latest-mac.yml'], ['Trunkr-0.58.0-setup.exe', 'Trunkr-0.58.0-setup.exe.blockmap'], ['latest.yml']],
    'the older app\'s feed, then the artifacts, the manifest last')
  assert.ok(lines.some((l) => l.includes(`gh release edit v0.58.0 --repo ${REPO} --prerelease=false --latest`)))
  assert.ok(!state.calls.some((c) => c[1] === 'edit'), 'nothing is promoted')
})

test('a complete, newer release becomes Latest in one call; an older one never does', () => {
  const a = artifacts()
  const full = ['latest-linux.yml', 'trunkr-mac.yml']
  const newer = fakeGh({ assets: [...full], latest: 'v0.57.0' })
  assert.deepEqual(publish(newer.gh, a), { latest: true, missing: [] })
  assert.equal(newer.state.latest, 'v0.58.0')
  const older = fakeGh({ assets: [...full], latest: 'v0.60.0' })
  assert.deepEqual(publish(older.gh, a), { latest: false, missing: [] })
  assert.equal(older.state.latest, 'v0.60.0')
  assert.ok(older.state.calls.some((c) => c[1] === 'edit' && c.includes('--latest=false')))
})

test('the older app\'s feed may be the other run\'s, but a release without it is not published', () => {
  const a = artifacts()
  // GitHub refuses this run's upload of it.
  const refusing = (fake) => (args) =>
    (args[1] === 'upload' && args.includes(OLDER_MAC_FEED) ? { status: 1, stdout: '', stderr: 'already_exists' } : fake.gh(args))
  const other = fakeGh({ assets: ['latest-linux.yml', 'trunkr-mac.yml', 'latest-mac.yml'] })
  assert.deepEqual(publish(refusing(other), a), { latest: true, missing: [] })
  const none = fakeGh({ assets: ['latest-linux.yml', 'trunkr-mac.yml'] })
  assert.throws(() => publish(refusing(none), a), /older app's latest-mac\.yml failed: already_exists/)
  assert.equal(none.state.latest, 'v0.57.0')
})

test('a create lost to another run adds to that release; any other failure throws', () => {
  const a = artifacts()
  const raced = fakeGh({ createFails: true })
  let looks = 0
  const gh = (args) => {
    if (args[0] === 'api' && args[1].includes('/releases/tags/') && looks++ === 1) raced.state.assets = []
    return raced.gh(args)
  }
  assert.equal(publish(gh, a).latest, false)
  // ... unless that other run has made it live already (#512).
  const promoted = fakeGh({ createFails: true })
  let peeks = 0
  const lost = (args) => {
    if (args[0] === 'api' && args[1].includes('/releases/tags/') && peeks++ === 1) Object.assign(promoted.state, { assets: ['latest.yml'], prerelease: false })
    return promoted.gh(args)
  }
  assert.throws(() => publish(lost, a), /is live and already has latest\.yml/)
  assert.ok(!promoted.state.calls.some((c) => c[1] === 'upload'))
  const broken = fakeGh({ createFails: true })
  assert.throws(() => publish(broken.gh, a), /could not create release/)
  const unauthorized = (args) => (args[0] === 'api' ? { status: 1, stdout: '', stderr: 'gh: Bad credentials (HTTP 401)' } : { status: 0, stdout: '', stderr: '' })
  assert.throws(() => publish(unauthorized, a), /HTTP 401/)
})

// #512: a release dispatched again for its tag must not replace what clients already download,
// but a live release may gain a platform it lacks, and a pre-release (the other platform's run, a
// rerun after a failed publish) takes any file.
test('a live release never gets a file replaced; a missing platform or a pre-release still uploads', () => {
  const a = artifacts()
  const live = fakeGh({ assets: ['trunkr-mac.yml', 'Trunkr-0.58.0-setup.exe'], prerelease: false })
  assert.throws(() => publish(live.gh, a), /v0\.58\.0 .* is live and already has Trunkr-0\.58\.0-setup\.exe:/)
  assert.ok(!live.state.calls.some((c) => c[0] === 'release'), 'nothing created, uploaded or edited')
  const lacking = fakeGh({ assets: ['trunkr-mac.yml', 'latest-mac.yml', 'Trunkr-0.58.0-arm64.dmg'], prerelease: false })
  assert.deepEqual(publish(lacking.gh, a), { latest: false, missing: ['latest-linux.yml'] })
  assert.ok(lacking.state.assets.includes('latest.yml'))
  assert.ok(!lacking.state.calls.some((c) => c[1] === 'upload' && c.includes(OLDER_MAC_FEED)), 'the older app\'s feed stays')
  const building = fakeGh({ assets: ['trunkr-mac.yml', 'Trunkr-0.58.0-setup.exe'] })
  assert.deepEqual(publish(building.gh, a), { latest: false, missing: ['latest-linux.yml'] })
  assert.ok(building.state.calls.some((c) => c[1] === 'upload' && c.includes('--clobber')))
})

// ---- build/installer.nsh: "delete my data" at the uninstall (#363) ----

const here = (name) => new URL(name, import.meta.url)

test('the uninstall deletes the user data only when asked, never at an update or silently', () => {
  const nsh = readFileSync(here('build/installer.nsh'), 'utf8').replaceAll('\r\n', '\n')
  const macro = nsh.match(/!macro customUnInstall\n([\s\S]*?)!macroend/)
  assert.ok(macro, 'customUnInstall is defined')
  const body = macro[1].split('\n').filter((l) => !l.trim().startsWith(';')).join('\n')
  // The update guard comes before anything that could set the yes.
  const guard = body.indexOf('${IfNot} ${isUpdated}')
  assert.ok(guard >= 0, 'guarded by ${isUpdated}')
  assert.ok(guard < body.indexOf('StrCpy $R2 "1"'))
  // The question's silent answer and its default are No.
  const ask = body.split('\n').find((l) => l.includes('MessageBox MB_YESNO'))
  assert.match(ask, /\/SD IDNO/)
  assert.match(ask, /MB_DEFBUTTON2/)
  // Kept terminals run from the data folder, outside of what the uninstaller removes: every other
  // uninstall that is no update ends them.
  assert.match(body, /\$\{ElseIfNot\} \$\{isUpdated\}[^$]*"\$INSTDIR\\\$\{APP_EXECUTABLE_FILENAME\}" --end-kept-terminals/)
  // The app deletes, by its own flag; never electron-builder's, which knows only one folder and does not ask.
  assert.match(body, /--delete-user-data/)
  const code = nsh.split('\n').filter((l) => !l.trim().startsWith(';'))
  assert.ok(!code.some((l) => l.includes('--delete-app-data')), 'electron-builder\'s flag is not used')
  const yml = readFileSync(here('electron-builder.yml'), 'utf8')
  assert.doesNotMatch(yml, /^\s*deleteAppDataOnUninstall/m)
})

test('the pinned template runs customUnInstall before it removes the files', (t) => {
  let template
  try {
    template = readFileSync(here('node_modules/app-builder-lib/templates/nsis/uninstaller.nsh'), 'utf8')
  } catch {
    t.skip('electron-builder is not installed here (npm ci in ci/installer)')
    return
  }
  const custom = template.indexOf('!insertmacro customUnInstall')
  const remove = template.indexOf('RMDir /r $INSTDIR')
  assert.ok(custom >= 0 && remove > custom, 'customUnInstall, then RMDir /r $INSTDIR')
})
