// The bundled release notes, read out of the Rust source they live in (`CHANGELOG` in
// crates/core/src/onboarding.rs): the same entries the app's "What's new" card shows become the
// public release page (publish-github-release.mjs), and a tag without its entry is refused before
// anything is built (check-release-tag.mjs). One list, so the card and the page cannot disagree.
//
// A strict reader for the one shape that constant has, not a Rust parser: `&[ Release { version,
// notes: &[ ReleaseNote { kind, title, body } … ] } … ]`, plain string literals, line and block
// comments, trailing commas. Anything else (a raw string, a const in place of a literal, a field
// it does not know) THROWS, so a reformat turns the release red instead of publishing a page with
// notes missing. ci/installer/release.test.mjs reads the real file on every CI run.
//
// node: builtins only, like sign-release.mjs: the publish job installs nothing.
// @ts-check

import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

/** @typedef {{ kind: string, title: string, body?: string }} ReleaseNote */
/** @typedef {{ version: string, notes: ReleaseNote[] }} ChangelogRelease */

/** The note kinds, as the public page names them: `NoteKind::Feature` -> 'feature'. */
export const NOTE_KINDS = { Feature: 'feature', Improvement: 'improvement', Fix: 'fix', Security: 'security' }

const START = /pub const CHANGELOG: &\[Release\] =/

// Resolved from THIS FILE's location, not the cwd: the notes must come from the same checkout the
// script came from, in CI the tag being released.
export const ONBOARDING_RS = join(dirname(dirname(dirname(fileURLToPath(import.meta.url)))), 'crates', 'core', 'src', 'onboarding.rs')

/** @typedef {{ t: 'str' | 'word' | 'punct', v: string }} Token */

/**
 * The tokens of `src`, read on demand: the parser stops at the array's `;`, so the rest of the
 * file (any Rust at all) is never looked at.
 * @param {string} src
 * @returns {Generator<Token>}
 */
function* tokenize(src) {
  let i = 0
  while (i < src.length) {
    const c = src[i]
    if (/\s/.test(c)) { i++; continue }
    if (src.startsWith('//', i)) { const n = src.indexOf('\n', i); i = n < 0 ? src.length : n; continue }
    if (src.startsWith('/*', i)) {
      const n = src.indexOf('*/', i + 2)
      if (n < 0) throw new Error('CHANGELOG: unterminated block comment')
      i = n + 2
      continue
    }
    if (c === '"') {
      let s = ''
      i++
      for (;;) {
        if (i >= src.length) throw new Error('CHANGELOG: unterminated string literal')
        const d = src[i]
        if (d === '"') { i++; break }
        if (d !== '\\') { s += d; i++; continue }
        const e = src[i + 1]
        if (e === 'n') s += '\n'
        else if (e === 't') s += '\t'
        else if (e === 'r') s += '\r'
        else if (e === '0') s += '\0'
        else if (e === '\\' || e === '"' || e === "'") s += e
        else if (e === 'u') {
          const m = /^\\u\{([0-9a-fA-F_]{1,8})\}/.exec(src.slice(i))
          if (!m) throw new Error('CHANGELOG: bad \\u escape')
          s += String.fromCodePoint(parseInt(m[1].replaceAll('_', ''), 16))
          i += m[0].length
          continue
        } else if (e === '\n' || e === '\r') {
          // A line continuation: the newline and the next line's leading whitespace go.
          i += 2
          while (i < src.length && /\s/.test(src[i])) i++
          continue
        } else throw new Error(`CHANGELOG: escape \\${e} is not read here`)
        i += 2
      }
      yield { t: 'str', v: s }
      continue
    }
    const word = /^[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*/.exec(src.slice(i))
    if (word) {
      // r"…" and r#"…"# would read as the word `r` and then a string: refuse them by name.
      if (word[0] === 'r' && (src[i + 1] === '"' || src[i + 1] === '#')) throw new Error('CHANGELOG: raw strings are not read here')
      yield { t: 'word', v: word[0] }
      i += word[0].length
      continue
    }
    if ('{}[](),:&;'.includes(c)) { yield { t: 'punct', v: c }; i++; continue }
    throw new Error(`CHANGELOG: unexpected '${c}'`)
  }
}

/**
 * The CHANGELOG constant of a Rust source text. Throws on anything outside its shape.
 * @param {string} rustText
 * @returns {ChangelogRelease[]}
 */
export function parseChangelog(rustText) {
  const m = START.exec(rustText)
  if (!m) throw new Error('no `pub const CHANGELOG: &[Release] =` in the source')
  const gen = tokenize(rustText.slice(m.index + m[0].length))
  /** @type {Token | undefined} */
  let ahead
  const peek = () => {
    if (ahead === undefined) { const r = gen.next(); ahead = r.done ? undefined : r.value }
    return ahead
  }
  const next = () => { const t = peek(); ahead = undefined; return t }
  /** @param {string} v */
  const punct = (v) => {
    const t = next()
    if (!t || t.t !== 'punct' || t.v !== v) throw new Error(`CHANGELOG: expected '${v}', found '${t ? t.v : 'end'}'`)
  }
  /** @param {string} v */
  const word = (v) => {
    const t = next()
    if (!t || t.t !== 'word' || t.v !== v) throw new Error(`CHANGELOG: expected ${v}, found '${t ? t.v : 'end'}'`)
  }
  const str = () => {
    const t = next()
    if (!t || t.t !== 'str') throw new Error(`CHANGELOG: expected a string literal, found '${t ? t.v : 'end'}'`)
    return t.v
  }
  /** @param {string} v */
  const isPunct = (v) => peek()?.t === 'punct' && peek()?.v === v
  /**
   * A `{ field: value, … }` body with exactly these fields, in any order.
   * @param {Record<string, () => unknown>} fields
   */
  const struct = (fields) => {
    /** @type {Record<string, unknown>} */
    const got = {}
    punct('{')
    while (!isPunct('}')) {
      const t = next()
      if (!t || t.t !== 'word' || !(t.v in fields)) throw new Error(`CHANGELOG: unexpected field '${t ? t.v : 'end'}'`)
      if (t.v in got) throw new Error(`CHANGELOG: field ${t.v} twice`)
      punct(':')
      got[t.v] = fields[t.v]()
      if (!isPunct('}')) punct(',')
    }
    punct('}')
    for (const f of Object.keys(fields)) if (!(f in got)) throw new Error(`CHANGELOG: field ${f} missing`)
    return got
  }
  /** @template T @param {() => T} item @returns {T[]} */
  const list = (item) => {
    punct('&')
    punct('[')
    const items = []
    while (!isPunct(']')) {
      items.push(item())
      if (!isPunct(']')) punct(',')
    }
    punct(']')
    return items
  }
  const kind = () => {
    const t = next()
    const name = t && t.t === 'word' ? t.v.replace(/^NoteKind::/, '') : ''
    if (!Object.hasOwn(NOTE_KINDS, name)) throw new Error(`CHANGELOG: '${t ? t.v : 'end'}' is not a NoteKind`)
    return NOTE_KINDS[/** @type {keyof typeof NOTE_KINDS} */ (name)]
  }
  const body = () => {
    if (peek()?.t === 'word' && peek()?.v === 'None') { next(); return undefined }
    word('Some')
    punct('(')
    const s = str()
    // rustfmt's `Some(\n "…",\n)` for a body too long for its line.
    if (isPunct(',')) next()
    punct(')')
    return s
  }
  const note = () => {
    word('ReleaseNote')
    const f = struct({ kind, title: str, body })
    /** @type {ReleaseNote} */
    const n = { kind: /** @type {string} */ (f.kind), title: /** @type {string} */ (f.title) }
    if (f.body !== undefined) n.body = /** @type {string} */ (f.body)
    return n
  }
  const release = () => {
    word('Release')
    const f = struct({ version: str, notes: () => list(note) })
    return { version: /** @type {string} */ (f.version), notes: /** @type {ReleaseNote[]} */ (f.notes) }
  }
  const releases = list(release)
  punct(';')
  return releases
}

/** @returns {ChangelogRelease[]} */
export function loadChangelog() {
  return parseChangelog(readFileSync(ONBOARDING_RS, 'utf8'))
}
