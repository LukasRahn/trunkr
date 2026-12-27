// Publish one platform of a release to GitHub Releases: the public repository that is the app's
// update feed and the download page. release.yml's `publish` and `publish-mac` jobs run it with
// the signed manifest and the artifacts:
//
//   node ci/installer/publish-github-release.mjs <tag> <signed-manifest> <artifact>...
//   env: GH_TOKEN (the RELEASES_REPO_TOKEN secret), RELEASES_REPO (owner/name)
//
// What it does, in this order, refusing loudly at the first thing it cannot establish:
//
//   1. the release exists — created if missing, as a PRE-RELEASE; refused if it is live and
//      already has one of this run's files;
//   2. the artifacts are uploaded, THEN the manifest (a client that resolves the new manifest must
//      find the file it names), and with every run the older app's macOS feed (below);
//   3. the release is promoted — pre-release flag off and marked "Latest", in one call — but only
//      once it carries ALL of FEED_MANIFESTS and that feed, and is not older than the current Latest.
//
// THE OLDER APP'S macOS FEED: the app under its former name reads `latest-mac.yml` from the Latest
// release of this same repository, and on a Mac it cannot install Trunkr: it looks for a bundle of
// its own name in the dmg, so it would fetch Trunkr's at every check and never update again. So
// Trunkr's macOS feed has a name of its own, and every release carries the last `latest-mac.yml` the
// older app got, unchanged (older-app/latest-mac.yml): such a Mac hears that it is up to date, and
// not a 404. On Windows the older app installs Trunkr from the shared `latest.yml`.
//
// Why (3): "Latest" is the one flag every client follows, and a release
// that is Latest while a platform's manifest is missing is a 404 for that platform's clients. This
// repository builds no Linux release yet (#35), so a release from here stays a
// pre-release until somebody decides by hand to make it live without them:
// `gh release edit <tag> --repo <repo> --prerelease=false --latest`. Every client
// keeps seeing the previous release until then.
//
// A PRE-RELEASE, and NOT `gh release create --latest=false`: measured against the real
// repository (2026-10-13), as long as no release was ever marked Latest explicitly GitHub answers
// `releases/latest` with the newest non-prerelease release, whatever `--latest=false` said. A
// pre-release is never Latest under either of GitHub's rules. Do not "simplify" this back.
//
// NOT covered: promotion is read-then-edit, and release.yml's concurrency group is per tag. Two
// runs completing two DIFFERENT releases at the same moment can both read the same Latest.
//
// RELEASE NOTES come from the CHANGELOG (changelog.mjs) and nowhere else — never `--generate-notes`:
// GitHub would write them from this repository's PR titles and branch names, into a public
// page.
//
// node: builtins ONLY: this process holds a token that can replace what a visitor downloads, and
// the job it runs in installs nothing. `gh` (preinstalled on GitHub-hosted runners) does the HTTP.
//
// What the token can and cannot do: whoever holds it can publish any bytes here. They cannot make
// an installed client accept them — that takes a manifest signed with UPDATE_SIGNING_KEY, which
// never enters this job. They CAN replace the installer a first-time visitor downloads.
//
// Every decision is a pure function or takes an injected `gh` runner, so release.test.mjs drives
// the whole choreography with a scripted fake.
// @ts-check

import { createHash } from 'node:crypto'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, realpathSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { stored } from '../names.mjs'
import { loadChangelog } from './changelog.mjs'
import { readFeedManifest } from './sign-release.mjs'

/** @typedef {{ status: number, stdout: string, stderr: string }} GhResult */
/** @typedef {(args: string[]) => GhResult} Gh */
/** @typedef {import('./changelog.mjs').ReleaseNote} ReleaseNote */
/** @typedef {import('./changelog.mjs').ChangelogRelease} ChangelogRelease */
/** @typedef {{ tag: string, version: string, repo: string, manifestPath: string, assetPaths: string[], olderMacFeed: string, notesFile: string, gh: Gh, log: (line: string) => void }} PublishArgs */

// The manifests a release must carry before it may become Latest — one per platform. The same
// three files the clients read (crates/update/src/feed.rs); the test suite pins that they agree.
export const FEED_MANIFESTS = ['latest.yml', 'latest-linux.yml', 'trunkr-mac.yml']

// The older app's macOS feed, as its last release has it (see the header).
export const OLDER_MAC_FEED = fileURLToPath(new URL('older-app/latest-mac.yml', import.meta.url))

// Plain vX.Y.Z only. Narrower than check-release-tag.mjs's shape on purpose: that one parses a
// prerelease in order to refuse it with its own reason; here the tag becomes a public release.
const RELEASE_TAG = /^v(\d+\.\d+\.\d+)$/
const REPO_SHAPE = /^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$/
// GitHub rewrites anything else in an asset name (a space becomes a dot), without saying so.
const ASSET_NAME = /^[A-Za-z0-9._-]+$/
const SIGNATURE_LINE = /^releaseSignature:[ \t]*\S+/m
// `gh api` on a missing resource: exit 1, stderr "gh: Not Found (HTTP 404)". Matched on the status
// in parentheses, which is the machine-shaped part of that line.
const HTTP_404 = /\(HTTP 404\)/

/** @param {unknown} err */
const messageOf = (err) => (err instanceof Error ? err.message : String(err))
/** @param {GhResult} r */
const errorOf = (r) => r.stderr.trim() || `gh exited ${r.status}`

/**
 * 'v0.56.0' -> '0.56.0'. null for anything that is not a plain release tag.
 * @param {unknown} tag
 * @returns {string | null}
 */
export function versionFromReleaseTag(tag) {
  const m = RELEASE_TAG.exec(typeof tag === 'string' ? tag : '')
  return m ? m[1] : null
}

/**
 * Numeric X.Y.Z compare: -1, 0 or 1. Both arguments must be plain versions.
 * @param {string} a
 * @param {string} b
 * @returns {number}
 */
export function compareVersions(a, b) {
  const pa = a.split('.').map(Number)
  const pb = b.split('.').map(Number)
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] < pb[i] ? -1 : 1
  }
  return 0
}

/**
 * null = the invocation is usable. A string = why not, rendered into an ::error:: annotation.
 * @param {{ tag: string, repo: string, token: string, manifestPath: string, assetPaths: string[] }} args
 * @returns {string | null}
 */
export function inputProblem({ tag, repo, token, manifestPath, assetPaths }) {
  if (!versionFromReleaseTag(tag)) return `'${tag}' is not a release tag (expected vX.Y.Z, no prerelease suffix)`
  if (!REPO_SHAPE.test(repo)) return `RELEASES_REPO is '${repo}' — expected owner/name of the public releases repository`
  // REQUIRED with no fallback, the DL_KNOWN_HOSTS posture (#203): an unset secret reaches this
  // step as an empty string, and a publish that quietly skipped itself would look like a release.
  if (token.trim().length === 0) {
    return 'GH_TOKEN is empty: the RELEASES_REPO_TOKEN secret of the environment release is not set. It is a fine-grained ' +
      `personal access token for ${repo} only, with Contents: Read and write. Set it and re-run this job.`
  }
  if (!manifestPath || assetPaths.length === 0) {
    return 'usage: publish-github-release.mjs <tag> <signed-manifest> <artifact>...'
  }
  if (basename(manifestPath) === basename(OLDER_MAC_FEED)) {
    return `${basename(manifestPath)} is the feed of the app under its former name, which cannot install Trunkr on a Mac: ` +
      "Trunkr's own is trunkr-mac.yml"
  }
  if (!FEED_MANIFESTS.includes(basename(manifestPath))) {
    return `${basename(manifestPath)} is not a feed manifest (expected one of ${FEED_MANIFESTS.join(', ')}) — ` +
      'it is uploaded under its file name, and that name is what decides whether a release is complete'
  }
  const odd = assetPaths.map((p) => basename(p)).find((name) => !ASSET_NAME.test(name))
  return odd
    ? `'${odd}' contains a character GitHub rewrites in an asset name — the manifest would then name a file the release does not have`
    : null
}

/**
 * @param {string} path
 * @param {{ path: string, sha512: string, size: number }} feed
 * @returns {string | null}
 */
function artifactMismatch(path, feed) {
  let size
  let sha512
  try {
    size = statSync(path).size
    sha512 = createHash('sha512').update(readFileSync(path)).digest('base64')
  } catch (err) {
    return `cannot read ${path}: ${messageOf(err)}`
  }
  if (size !== feed.size) return `size of ${path} (${size}) does not match the manifest (${feed.size}) — refusing to publish`
  if (sha512 !== feed.sha512) return `sha512 of ${path} does not match the manifest — refusing to publish`
  return null
}

/**
 * null = the signed manifest and the files on disk belong together and to this version.
 *
 * sign-release.mjs --append already tied the token to these files. This re-check is not distrust
 * of it: what is uploaded here is public within seconds.
 * @param {{ manifestText: string, version: string, assetPaths: string[] }} args
 * @returns {string | null}
 */
export function manifestProblem({ manifestText, version, assetPaths }) {
  // Clients fail CLOSED on a missing signature (#425): an unsigned manifest in the Latest release
  // strands every update, so it must never be uploaded.
  if (!SIGNATURE_LINE.test(manifestText)) return 'the manifest carries no releaseSignature line — refusing to publish an unsigned manifest'
  let feed
  try {
    feed = readFeedManifest(manifestText)
  } catch (err) {
    return messageOf(err)
  }
  if (feed.version !== version) return `the manifest is for ${feed.version}, but the tag being released is ${version}`
  const artifact = assetPaths.find((p) => basename(p) === feed.path)
  if (!artifact) {
    return `the manifest names ${feed.path}, which is not among the files to upload (${assetPaths.map((p) => basename(p)).join(', ') || 'none'})`
  }
  return artifactMismatch(artifact, feed)
}

/**
 * null = `path` is the older app's own macOS feed. A string = why this release must not go out.
 * @param {string} path
 * @returns {string | null}
 */
export function olderMacFeedProblem(path) {
  let text
  try {
    text = readFileSync(path, 'utf8')
  } catch (err) {
    return `the older app's macOS feed is missing (${messageOf(err)}): every Mac that runs it would get a 404`
  }
  if (!SIGNATURE_LINE.test(text)) return `${path} carries no releaseSignature line: it is not the feed the older app's release had`
  let feed
  try {
    feed = readFeedManifest(text)
  } catch (err) {
    return messageOf(err)
  }
  const older = `${stored('OLD_APP')}-${feed.version}-`
  return feed.path.startsWith(older) && feed.path.endsWith('.dmg')
    ? null
    : `${path} names ${feed.path}, not a dmg of the older app (${older}….dmg): a Mac that runs it cannot install anything else`
}

// One section per kind, in this order. A kind with no notes gets no heading.
const NOTE_SECTIONS = [
  { kind: 'feature', heading: '✨ New' },
  { kind: 'improvement', heading: '⚡ Improved' },
  { kind: 'fix', heading: '🐛 Fixed' },
  { kind: 'security', heading: '🔒 Security' }
]
// Exported so the suite can assert every kind the CHANGELOG knows has a section here: a kind
// added there and forgotten here would be dropped from the public notes without a sound.
export const NOTE_KINDS = NOTE_SECTIONS.map((s) => s.kind)

/** @param {ReleaseNote} note */
const noteLine = (note) => (note.body ? `- **${note.title}.** ${note.body}` : `- **${note.title}**`)

// A release page lists every asset, the updater's files included. Say which one a person wants.
// Windows and macOS: Linux is not built here yet (#35). Neither is signed: Windows warns before the
// setup starts, and macOS blocks the app's first start until it is allowed in System Settings.
/** @param {string} v */
const downloadsBlock = (v) => [
  '### Downloads',
  '',
  `- **Windows:** \`Trunkr-${v}-setup.exe\`. When Windows says "Windows protected your PC": More info → Run anyway.`,
  `- **macOS (Apple Silicon and Intel):** \`Trunkr-${v}-universal.dmg\`. First start: System Settings → Privacy & Security → Open Anyway.`,
  '',
  'The `.yml` and `.blockmap` files belong to the in-app updater. An installed Trunkr updates ' +
    'itself and checks every update against a signing key built into the app.'
].join('\n')

/**
 * The public release notes for `version`, or null when the changelog has no entry for it — the
 * caller refuses then: the bump PR adds the entry, so a missing one means the tag is on a commit
 * whose changelog is wrong, and an empty public page would hide exactly that.
 * @param {string} version
 * @param {ChangelogRelease[]} changelog
 * @returns {string | null}
 */
export function renderReleaseNotes(version, changelog) {
  const release = changelog.find((r) => r.version === version)
  if (!release) return null
  const sections = NOTE_SECTIONS
    .map((s) => ({ heading: s.heading, notes: release.notes.filter((n) => n.kind === s.kind) }))
    .filter((s) => s.notes.length > 0)
    .map((s) => [`### ${s.heading}`, '', ...s.notes.map(noteLine)].join('\n'))
  const body = sections.length > 0 ? sections.join('\n\n') : 'No user-facing changes in this release.'
  return `${body}\n\n${downloadsBlock(version)}\n`
}

// A release's asset names and whether it is live (neither a draft nor a pre-release), or null when
// the release does not exist. ANY other failure throws: an expired token answers 401, and reading
// that as "no such release, create it" would turn one clear error into a confusing second one.
/**
 * @param {Gh} gh  @param {string} repo  @param {string} tag
 * @returns {{ names: string[], live: boolean } | null}
 */
function readRelease(gh, repo, tag) {
  const r = gh(['api', `repos/${repo}/releases/tags/${tag}`, '--jq', '{draft, prerelease, names: [.assets[].name]}'])
  if (r.status === 0) {
    const release = JSON.parse(r.stdout)
    return { names: release.names, live: !release.draft && !release.prerelease }
  }
  if (HTTP_404.test(r.stderr)) return null
  throw new Error(`cannot read release ${tag} of ${repo}: ${errorOf(r)}`)
}

// #512: a live release's files are what clients and visitors already have, so a re-dispatched tag
// never replaces one. A platform a live release lacks may still be added, and a pre-release is
// still being built: the other platform's run, or a rerun after a failed publish, writes to it.
/** @param {PublishArgs} a  @param {{ names: string[], live: boolean }} release */
function refuseLive(a, release) {
  const taken = release.live ? [...a.assetPaths, a.manifestPath].map((p) => basename(p)).filter((name) => release.names.includes(name)) : []
  if (taken.length > 0) {
    throw new Error(`release ${a.tag} in ${a.repo} is live and already has ${taken.join(', ')}: refusing to replace it. A new build needs a new version.`)
  }
}

// The tag of the release currently flagged Latest, or null when none is.
/**
 * @param {Gh} gh  @param {string} repo
 * @returns {string | null}
 */
function latestReleaseTag(gh, repo) {
  const r = gh(['api', `repos/${repo}/releases/latest`, '--jq', '.tag_name'])
  if (r.status === 0) return r.stdout.trim() || null
  if (HTTP_404.test(r.stderr)) return null
  throw new Error(`cannot read the latest release of ${repo}: ${errorOf(r)}`)
}

/**
 * @param {Gh} gh  @param {string[]} args  @param {string} what
 */
function ghOrThrow(gh, args, what) {
  const r = gh(args)
  if (r.status !== 0) throw new Error(`${what} failed: ${errorOf(r)}`)
}

// Race-safe on purpose (each platform's job publishes the SAME tag, and a re-run lands here too):
// the loser's create fails; if the release is there when it looks again, the other run won and
// this one simply adds its platform. Not a draft: two concurrent --draft creates would produce two
// drafts for one tag. A PRE-RELEASE (see the header for why `--latest=false` is not enough): it is
// what keeps an incomplete release from being Latest.
/** @param {PublishArgs} a  @returns {{ names: string[], live: boolean }} the release as it was found */
function ensureRelease(a) {
  const existing = readRelease(a.gh, a.repo, a.tag)
  if (existing !== null) {
    refuseLive(a, existing)
    a.log(`release ${a.tag} exists in ${a.repo} — adding this platform to it`)
    return existing
  }
  const created = a.gh([
    'release', 'create', a.tag, '--repo', a.repo, '--title', `Trunkr ${a.version}`,
    '--notes-file', a.notesFile, '--prerelease'
  ])
  if (created.status === 0) {
    a.log(`created release ${a.tag} in ${a.repo} (a pre-release, not Latest, until every platform is uploaded)`)
    return { names: [], live: false }
  }
  const raced = readRelease(a.gh, a.repo, a.tag)
  if (raced !== null) {
    refuseLive(a, raced)
    a.log(`release ${a.tag} was created by another run in the meantime — adding this platform to it`)
    return raced
  }
  throw new Error(`could not create release ${a.tag} in ${a.repo}: ${errorOf(created)}`)
}

// With every run, not only the macOS one: a release promoted by hand without its macOS build has it
// too. Both platforms' runs bring the same file, and of two uploads at once GitHub refuses one: then
// the other's is there. On a live release the file stays as it is (#512).
/** @param {PublishArgs} a  @param {{ names: string[], live: boolean }} release */
function uploadOlderMacFeed(a, release) {
  const name = basename(a.olderMacFeed)
  if (release.live && release.names.includes(name)) return
  const r = a.gh(['release', 'upload', a.tag, a.olderMacFeed, '--repo', a.repo, '--clobber'])
  if (r.status !== 0 && !readRelease(a.gh, a.repo, a.tag)?.names.includes(name)) {
    throw new Error(`uploading the older app's ${name} failed: ${errorOf(r)}`)
  }
}

/**
 * @param {PublishArgs} a
 * @returns {{ latest: boolean, missing: string[] }}
 */
function promoteWhenComplete(a) {
  // The by-hand way to make this release live. `--prerelease=false` is part of it: GitHub refuses
  // a bare `--latest` on a pre-release.
  const byHand = `gh release edit ${a.tag} --repo ${a.repo} --prerelease=false --latest`
  const names = readRelease(a.gh, a.repo, a.tag)?.names ?? []
  const missing = [...FEED_MANIFESTS, basename(a.olderMacFeed)].filter((m) => !names.includes(m))
  if (missing.length > 0) {
    // Worded as what THIS RUN did, not as the release's state: the script does not read whether
    // somebody promoted the release by hand in the meantime.
    a.log(`::notice::${a.tag} is uploaded for this platform, but this run does NOT make it live: still waiting for ${missing.join(', ')}. ` +
      'Unless it was promoted by hand it stays a pre-release, and every client keeps seeing the previous release, until all three ' +
      'platforms are published (this repository builds no Linux release yet, #35). ' +
      `To go live without them, and ONLY while no newer release is Latest: ${byHand}`)
    return { latest: false, missing }
  }
  const current = latestReleaseTag(a.gh, a.repo)
  const currentVersion = current ? versionFromReleaseTag(current) : null
  if (current && !currentVersion) {
    // Left a pre-release on purpose: as a plain release next to a Latest nobody here can rank, it
    // is GitHub that would decide which of the two is Latest.
    a.log(`::warning::${a.tag} is complete, but the current Latest release of ${a.repo} is '${current}', which is not a version tag. ` +
      `Not touching it; ${a.tag} stays a pre-release. If ${a.tag} should be live: ${byHand}`)
    return { latest: false, missing: [] }
  }
  if (currentVersion && compareVersions(a.version, currentVersion) < 0) {
    // Complete, so no longer a pre-release — but never Latest. With a NEWER release as Latest this
    // is safe under both of GitHub's rules (measured: an older release edited this way did not
    // take Latest from an explicitly promoted one, nor from one GitHub had picked by itself).
    ghOrThrow(a.gh, ['release', 'edit', a.tag, '--repo', a.repo, '--prerelease=false', '--latest=false'],
      `publishing ${a.tag} as a plain release`)
    a.log(`::notice::${a.tag} is complete but older than the current Latest ${current} — leaving Latest where it is`)
    return { latest: false, missing: [] }
  }
  // ONE call: there is no moment in which this is a plain release that is not Latest yet.
  ghOrThrow(a.gh, ['release', 'edit', a.tag, '--repo', a.repo, '--prerelease=false', '--latest'], `marking ${a.tag} as Latest`)
  a.log(`${a.tag} is now the Latest release of ${a.repo}${current && current !== a.tag ? ` (was ${current})` : ''}`)
  return { latest: true, missing: [] }
}

/**
 * The whole publish, with `gh` injected. Throws on anything it cannot establish.
 * @param {PublishArgs} a
 * @returns {{ latest: boolean, missing: string[] }}
 */
export function publishRelease(a) {
  uploadOlderMacFeed(a, ensureRelease(a))
  // Artifacts FIRST, manifest LAST: a client that resolves the new manifest must find the file it
  // names. --clobber makes `gh run rerun --failed` idempotent — same bytes, from the same cache.
  ghOrThrow(a.gh, ['release', 'upload', a.tag, ...a.assetPaths, '--repo', a.repo, '--clobber'],
    `uploading ${a.assetPaths.map((p) => basename(p)).join(', ')}`)
  ghOrThrow(a.gh, ['release', 'upload', a.tag, a.manifestPath, '--repo', a.repo, '--clobber'],
    `uploading ${basename(a.manifestPath)}`)
  return promoteWhenComplete(a)
}

/**
 * @param {string[]} args
 * @returns {GhResult}
 */
function runGh(args) {
  const r = spawnSync('gh', args, { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 })
  // r.status is null when gh could not be spawned at all; that is a failure, not a pass.
  return { status: r.status ?? 1, stdout: r.stdout ?? '', stderr: r.stderr || (r.error ? messageOf(r.error) : '') }
}

/** @param {string} message  @returns {never} */
function refuse(message) {
  console.error(`::error::Refusing to publish: ${message}`)
  process.exit(1)
}

async function main() {
  const [tag = '', manifestPath = '', ...assetPaths] = process.argv.slice(2)
  const repo = process.env.RELEASES_REPO ?? ''
  const token = process.env.GH_TOKEN ?? ''
  const problem = inputProblem({ tag, repo, token, manifestPath, assetPaths })
  if (problem) refuse(problem)
  const version = versionFromReleaseTag(tag) ?? ''
  const manifestIssue = manifestProblem({ manifestText: readFileSync(manifestPath, 'utf8'), version, assetPaths })
  if (manifestIssue) refuse(manifestIssue)
  const olderIssue = olderMacFeedProblem(OLDER_MAC_FEED)
  if (olderIssue) refuse(olderIssue)
  const notes = renderReleaseNotes(version, loadChangelog())
  if (notes === null) {
    refuse(`the CHANGELOG (crates/core/src/onboarding.rs) has no entry for ${version}. The release bump adds it; a tag on a commit without one must not get an empty public release page.`)
  }
  const notesFile = join(mkdtempSync(join(tmpdir(), 'trunkr-release-notes-')), 'notes.md')
  writeFileSync(notesFile, notes, 'utf8')
  const result = publishRelease({ tag, version, repo, manifestPath, assetPaths, olderMacFeed: OLDER_MAC_FEED, notesFile, gh: runGh, log: console.log })
  console.log(`published ${basename(manifestPath)} for ${tag} to https://github.com/${repo}/releases/tag/${tag}` +
    (result.latest ? ' — live (Latest)' : ' — not promoted by this run'))
}

// import.meta.url is this file's REALPATH, process.argv[1] whatever form invoked it.
/** @param {string} p */
function realFileUrl(p) {
  let real = p
  try { real = realpathSync(p) } catch { /* no such path (yet) — compare the raw path instead */ }
  return pathToFileURL(real).href
}

if (process.argv[1] && import.meta.url === realFileUrl(process.argv[1])) {
  main().catch((err) => {
    console.error(`::error::publish failed: ${messageOf(err)}`)
    process.exit(1)
  })
}
