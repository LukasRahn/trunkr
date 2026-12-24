// The release-ref guard (Electron's scripts/check-release-tag.mjs, #513 there): the checks a `v*`
// tag must pass before release.yml builds or publishes anything.
//
//   1. the tag is a plain vX.Y.Z (no prerelease: there is no prerelease channel to publish to);
//   2. the CHANGELOG at that commit has an entry for X.Y.Z. This app's version is not in the
//      repository (Cargo.toml and package.json carry 0.0.0, the build sets the tag's version), so
//      the release bump is the changelog entry, and this is Electron's "tag matches package.json";
//   3. the tagged commit is REACHABLE FROM main: a tag on a branch would otherwise build and
//      publish past the CI run on main. A second check only: this file comes from the tag's own
//      tree, so the one that counts is release.yml's `guard`, in main's YAML (#303).
//
//   node ci/installer/check-release-tag.mjs <tag> [origin/main]
//
// FAIL CLOSED: anything it cannot positively establish refuses the release, and there is no skip.
// node: builtins only, so it runs before anything is installed or built.
// @ts-check

import { spawnSync } from 'node:child_process'
import { realpathSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { loadChangelog } from './changelog.mjs'

const TAG_SHAPE = /^v(\d+\.\d+\.\d+(?:[-.][0-9A-Za-z.-]+)?)$/
// Matched separately so a prerelease tag is refused with its own reason, not as "not a tag".
const PRERELEASE_SUFFIX = /^\d+\.\d+\.\d+[-.]/

/** @typedef {{ status: number, stdout: string }} GitResult */
/** @typedef {import('./changelog.mjs').ChangelogRelease} ChangelogRelease */

/**
 * 'v0.58.0' -> '0.58.0'. null when the argument is not a release tag at all.
 * @param {unknown} tag
 * @returns {string | null}
 */
export function versionFromTag(tag) {
  const m = TAG_SHAPE.exec(typeof tag === 'string' ? tag.trim() : '')
  return m ? m[1] : null
}

/**
 * null = release allowed. A string = the reason to refuse, rendered into an ::error:: annotation.
 * Every non-zero `git` status refuses: `merge-base --is-ancestor` answers 0/1, a missing ref 128,
 * a missing git no status at all.
 * @param {{ tag: unknown, changelog: ChangelogRelease[], mainRef: string, git: (args: string[]) => GitResult }} args
 * @returns {string | null}
 */
export function releaseTagProblem({ tag, changelog, mainRef, git }) {
  const version = versionFromTag(tag)
  if (!version) return `'${tag}' is not a release tag (expected vX.Y.Z)`
  if (PRERELEASE_SUFFIX.test(version)) {
    return `tag ${tag} is a prerelease, and there is no prerelease channel to publish it to. Tag the plain vX.Y.Z.`
  }
  if (!changelog.some((r) => r.version === version)) {
    return `CHANGELOG (crates/core/src/onboarding.rs) has no entry for ${version}. The release bump adds it: ` +
      'it is the "What\'s new" card and the public release page. Tag the commit that has it.'
  }
  const head = git(['rev-parse', '--verify', '--quiet', 'HEAD^{commit}'])
  if (head.status !== 0 || head.stdout.trim().length === 0) {
    return 'cannot resolve HEAD to a commit — is this a git checkout?'
  }
  const main = git(['rev-parse', '--verify', '--quiet', `${mainRef}^{commit}`])
  if (main.status !== 0 || main.stdout.trim().length === 0) {
    return `${mainRef} is not present in this checkout, so the ancestry of ${tag} cannot be established. ` +
      'release.yml checks out with fetch-depth: 0 so that this ref exists; refusing an unverified ref.'
  }
  const anc = git(['merge-base', '--is-ancestor', head.stdout.trim(), main.stdout.trim()])
  if (anc.status !== 0) {
    return `the commit ${tag} points at (${head.stdout.trim().slice(0, 12)}) is NOT reachable from ${mainRef}. ` +
      'Only a commit on main may be released: tag the squash-merged commit on main.'
  }
  return null
}

/**
 * @param {string[]} args
 * @returns {GitResult}
 */
function runGit(args) {
  const r = spawnSync('git', args, { encoding: 'utf8' })
  // r.status is null when git could not be spawned at all: a failure, not a pass.
  return { status: r.status ?? 1, stdout: r.stdout ?? '' }
}

function main() {
  // No GITHUB_REF_NAME fallback: release.yml runs on main, so that names the branch, not the tag.
  const tag = process.argv[2] ?? ''
  const mainRef = process.argv[3] ?? 'origin/main'
  let changelog
  try {
    changelog = loadChangelog()
  } catch (err) {
    console.error(`::error::cannot read the CHANGELOG: ${err instanceof Error ? err.message : String(err)}`)
    process.exit(1)
  }
  const problem = releaseTagProblem({ tag, changelog, mainRef, git: runGit })
  if (problem) {
    console.error(`::error::Refusing to release: ${problem}`)
    process.exit(1)
  }
  console.log(`release ref OK: ${tag} has its CHANGELOG entry and is reachable from ${mainRef}`)
}

// import.meta.url is this file's REALPATH, process.argv[1] whatever form invoked it (Electron #706).
/** @param {string} p */
function realFileUrl(p) {
  let real = p
  try { real = realpathSync(p) } catch { /* no such path (yet): compare the raw path */ }
  return pathToFileURL(real).href
}

if (process.argv[1] && import.meta.url === realFileUrl(process.argv[1])) main()
