// The bundled plugin list's fields for what a plugin's skills and commands bring (#904), read from
// the plugin's files at the commit the list pins, each file checked against its manifest:
//   - `has.hooks`: also hooks in a skill's or command's front matter;
//   - `has.monitors`: also monitors under `experimental.monitors` in its plugin.json;
//   - `has.loadCommands`: a skill or command that runs a command when it loads (`` !`…` ``);
//   - `allowedTools`: every `allowed-tools` value of its skills and commands, as the app folds it.
// An entry the app refuses whatever the list says (a front matter it cannot be sure of, commands
// described in its plugin.json) is left out, and so is one that lets Claude run a downloader
// without asking (#945: a rule of the list, which only the crate's tests hold). The app (`undeclared` in
// crates/core/src/library_items.rs) refuses an install that brings more than the list names, so
// the two must read a file alike: this is a port of its reading, and library-fields.test.mjs and
// the crate's tests run both over the same cases (crates/core/src/library_checks.json).
//   node scripts/library-fields.mjs           report what would change
//   node scripts/library-fields.mjs --write   write it into crates/core/src/library_plugins.json
// Needs the network: the manifests from the website, the files from GitHub.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { stored } from '../ci/names.mjs';

const LIST = new URL('../crates/core/src/library_plugins.json', import.meta.url);
const SITE = stored('SITE');

// What Rust's `char::is_whitespace` takes (Unicode White_Space).
const WHITE = new Set(
  [0x9, 0xa, 0xb, 0xc, 0xd, 0x20, 0x85, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
    0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
  ].map(c => String.fromCodePoint(c)),
);
const BOM = String.fromCodePoint(0xfeff);
// Line breaks YAML may read besides LF, which the app refuses in a front matter.
const OTHER_BREAKS = [0xd, 0x85, 0x2028, 0x2029].map(c => String.fromCodePoint(c));
const white = c => WHITE.has(c);
const blank = c => white(c) || c === BOM;
// Rust's `char::is_alphanumeric`: Alphabetic, or a number (Nd, Nl, No).
const alnum = c => /^[\p{Alphabetic}\p{N}]$/u.test(c);
const nameChar = c => alnum(c) || '_-.'.includes(c);
const digit = c => c >= '0' && c <= '9';

/** The index of the first code point of `s` at or after `from` that `pred` takes; -1 for none. */
function findIdx(s, pred, from = 0) {
  for (let i = from; i < s.length; ) {
    const c = String.fromCodePoint(s.codePointAt(i));
    if (pred(c)) return i;
    i += c.length;
  }
  return -1;
}

/** The last code point of `s`, or undefined. */
function lastChar(s) {
  if (!s) return undefined;
  const low = s.charCodeAt(s.length - 1);
  return low >= 0xdc00 && low <= 0xdfff && s.length > 1 ? s.slice(-2) : s.slice(-1);
}

const trimmed = s => {
  const start = findIdx(s, c => !white(c));
  if (start < 0) return '';
  let end = s.length;
  while (end > start && white(lastChar(s.slice(0, end)))) end -= lastChar(s.slice(0, end)).length;
  return s.slice(start, end);
};
const words = s => {
  const out = [];
  let word = '';
  for (const c of s) {
    if (white(c)) {
      if (word) out.push(word);
      word = '';
    } else word += c;
  }
  if (word) out.push(word);
  return out;
};

/** `library_items::front_matter`: the keys and their folded values; null for a block it refuses. */
export function frontMatter(text) {
  const start = findIdx(text, c => !blank(c));
  const t = start < 0 ? '' : text.slice(start);
  if (!t.startsWith('---')) return [];
  const rest = t.slice(3);
  let blanks = findIdx(rest, c => !blank(c));
  if (blanks < 0) blanks = rest.length;
  const nl = rest.slice(0, blanks).lastIndexOf('\n');
  if (nl < 0) return [];
  const block = rest.slice(nl + 1);
  const end = block.indexOf('---');
  if (end < 0) return [];
  const keys = [];
  for (let line of block.slice(0, end).split('\n')) {
    if (line.endsWith('\r')) line = line.slice(0, -1);
    if (OTHER_BREAKS.some(b => line.includes(b))) return null;
    const colon = line.indexOf(':');
    const k = colon < 0 ? '' : line.slice(0, colon);
    const after = colon < 0 ? '' : line.slice(colon + 1);
    const isKey = k !== '' && /^[A-Za-z0-9_-]+$/.test(k) && (after === '' || after[0] === ' ' || after[0] === '\t');
    if (isKey) {
      if (keys.some(([had]) => had === k)) return null;
      keys.push([k, [after]]);
    } else if (trimmed(line) === '' || line.startsWith('#')) {
      continue;
    } else if (keys.length > 0 && line.startsWith(' ')) {
      keys.at(-1)[1].push(line);
    } else {
      return null;
    }
  }
  return keys.map(([k, parts]) => [k, words(parts.join(' ')).join(' ')]);
}

const asciiUpper = s => s.replace(/[a-z]/g, c => c.toUpperCase());
const isArguments = s => s.length === 9 && [...s].every(c => c.charCodeAt(0) < 128) && asciiUpper(s) === 'ARGUMENTS';

/** `library_items::fill`: each placeholder Claude Code fills before it looks for commands, as `by`. */
export function fill(text, named, by) {
  let out = '';
  let rest = text;
  for (let at = rest.indexOf('$'); at >= 0; at = rest.indexOf('$')) {
    out += rest.slice(0, at);
    const after = rest.slice(at + 1);
    const run = ok => {
      const i = findIdx(after, c => !ok(c));
      return i < 0 ? after.length : i;
    };
    const index = t => {
      if (!t.startsWith('[')) return 0;
      const n = t.slice(1).indexOf(']');
      return n > 0 && /^[0-9]+$/.test(t.slice(1, n + 1)) ? n + 2 : 0;
    };
    let len = 0;
    const b = after.startsWith('{') ? after.slice(1) : null;
    const n = b === null ? -1 : findIdx(b, c => !nameChar(c));
    if (n > 0 && b.slice(n).startsWith('}')) {
      len = n + 2;
    } else {
      const args = isArguments(after.slice(0, 9)) ? 9 + index(after.slice(9)) : 0;
      const name = named ? run(nameChar) : run(digit);
      len = Math.max(args, name);
    }
    out += len === 0 ? '$' : by;
    rest = after.slice(len);
  }
  return out + rest;
}

/** `library_items::command_form`: a `` !`…` `` after anything but a letter or digit, or a ```` ```! ```` fence. */
export function commandForm(text) {
  if (text.includes('```!') || text.includes('~~~!')) return true;
  for (let at = text.indexOf('!`'); at >= 0; at = text.indexOf('!`', at + 2)) {
    const before = lastChar(text.slice(0, at));
    const end = text.indexOf('`', at + 2);
    if ((before === undefined || !alnum(before)) && end > at + 2) return true;
  }
  return false;
}

/** The arguments `library_items::runs_on_load` fills in, in its order (none with a `!`, #904). */
export const FILLS = ['', ' ', '`', '```', '`x`'];

/** `library_items::runs_on_load`. */
export function runsOnLoad(text, named) {
  return (
    commandForm(text) ||
    FILLS.some(by => {
      let filled = text;
      for (let i = 0; i < 8; i += 1) {
        const next = fill(filled, named, by);
        if (next === filled) return false;
        if (commandForm(next)) return true;
        filled = next;
      }
      return true;
    })
  );
}

/**
 * What a skill's `SKILL.md` or a command's file brings, as `library_items::file_brings` reads it:
 * `null` for a front matter it cannot be sure of.
 */
export function skillBrings(text) {
  const front = frontMatter(text);
  if (front === null) return null;
  const value = key => front.find(([k]) => k === key)?.[1];
  const args = value('arguments');
  const plainNames = v => [...v].every(c => nameChar(c) || ' ,[]'.includes(c));
  return {
    hooks: front.some(([k]) => k === 'hooks'),
    loads: (args !== undefined && !plainNames(args)) || runsOnLoad(text, args !== undefined),
    allowed: value('allowed-tools') ?? null,
  };
}

const lower = s => s.replace(/[A-Z]/g, c => c.toLowerCase());
const DEVICE = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i;
/**
 * `library_items::path_ok` for plain ASCII paths; any other counts as one it refuses, which only
 * makes `skillFiles` read more than the app does.
 */
const pathOk = p =>
  p !== '' &&
  p.length <= 240 &&
  p.split('/').length <= 16 &&
  p.split('/').every(part => /^[A-Za-z0-9_.-]+$/.test(part) && part !== '.' && part !== '..' && !part.endsWith('.') && !DEVICE.test(part));

/** `library_items::skill_files`: which of a plugin's `paths` are its skills and commands. */
export function skillFiles(paths, config) {
  const md = p => lower(p).endsWith('.md');
  let named = config === null ? null : [];
  for (const key of ['commands', 'skills']) {
    if (named === null || !Object.hasOwn(config, key)) continue;
    const value = config[key];
    for (const given of Array.isArray(value) ? value : [value]) {
      const path = typeof given !== 'string' ? null : (given.startsWith('./') ? given.slice(2) : given).replace(/\/+$/, '');
      if (path === null || !pathOk(path)) {
        named = null;
        break;
      }
      if (key === 'commands' || md(path)) named.push(lower(path));
    }
  }
  return paths.filter(path => {
    const l = lower(path);
    const under = dir => l.startsWith(dir) && (l.length === dir.length || l[dir.length] === '/');
    const skill = l === 'skill.md' || l.endsWith('/skill.md');
    return md(path) && (named === null || skill || under('commands') || named.some(under));
  });
}

/** Whether `config` describes commands or skills itself (a map): the app refuses those whole. */
export const describes = config =>
  config !== null &&
  ['commands', 'skills'].some(k => Object.hasOwn(config, k) && config[k] !== null && typeof config[k] === 'object' && !Array.isArray(config[k]));

/** `library_items::undeclared`'s monitors under `experimental`. */
export const experimentalMonitors = config => {
  const e = config?.experimental;
  return e !== undefined && (e === null || typeof e !== 'object' || Array.isArray(e) || Object.hasOwn(e, 'monitors'));
};

const FETCHERS = ['curl', 'wget', 'iwr', 'irm', 'invoke-webrequest', 'invoke-restmethod'];

/** Whether allowed tools let Claude run a downloader without asking (#945), as the crate's
 * `no_listed_skill_pipes_a_download_into_a_shell_unasked` reads them: not offered. */
export function downloads(allowed) {
  const lower = allowed.join(' ').replace(/[A-Z]/g, c => c.toLowerCase());
  return lower.split(/[^a-z0-9-]/).some(word => FETCHERS.includes(word));
}

/** `library_items::yaml_hides`: whether YAML could read an `allowed-tools` value as other tools than its text (#931). */
export function yamlHides(value) {
  let escape = false;
  for (let i = 0; i < value.length; i += 1) {
    if (value[i] === '\\') {
      escape ||= value[i + 1] !== '"' && value[i + 1] !== '\\';
      i += 1;
    }
  }
  let before = '';
  for (const c of value) {
    if ('&*!'.includes(c)) {
      let end = before.length;
      while (end > 0 && white(lastChar(before.slice(0, end)))) end -= lastChar(before.slice(0, end)).length;
      const trimmed = before.slice(0, end);
      const last = words(trimmed).at(-1);
      const blank = end < before.length;
      const comment = words(trimmed).some(w => w.startsWith('#'));
      const jsonKey = trimmed.endsWith(':') && /["'\]}]\s*$/u.test(trimmed.slice(0, -1));
      if (trimmed === '' || /[[{,]$/.test(trimmed) || jsonKey) return true;
      if (blank && (comment || last === '-' || last === '?' || trimmed.endsWith(':'))) return true;
    }
    before += c;
  }
  return escape && value.includes('"');
}

/** `mcp_library::plain`, a little stricter: no control or format character at all. */
const plain = (t, max) => t.trim() !== '' && [...t].length <= max && !/[\p{Cc}\p{Cf}]/u.test(t);

async function get(url) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      const res = await fetch(url, { headers: { 'user-agent': 'library-fields' } });
      if (!res.ok) throw new Error(`${res.status} ${url}`);
      return Buffer.from(await res.arrayBuffer());
    } catch (e) {
      if (attempt === 4) throw e;
      await new Promise(r => setTimeout(r, 800 * attempt));
    }
  }
}

const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const decode = bytes => new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes);

/** A file of `item` at its commit, checked against its manifest entry. */
async function file(item, f) {
  const path = [item.path, f.path].filter(Boolean).join('/').split('/').map(encodeURIComponent).join('/');
  const bytes = await get(`https://raw.githubusercontent.com/${item.repo}/${item.sha}/${path}`);
  if (bytes.length !== f.size || sha256(bytes) !== f.sha256) throw new Error(`${item.id}: ${f.path} is not what its manifest says`);
  return bytes;
}

/** What `item`'s skills and commands bring, from its files. */
async function read(item) {
  // By the pinned hash first, as the app fetches it (#905); the current one while the site has no such copy.
  const pinned = `${SITE}/library/plugins/${item.id}.${item.manifestSha256}.json`;
  const manifestBytes = await get(pinned).catch(() => get(`${SITE}/library/plugins/${item.id}.json`));
  if (sha256(manifestBytes) !== item.manifestSha256) throw new Error(`${item.id}: not the pinned manifest`);
  const { files } = JSON.parse(manifestBytes.toString('utf8'));
  const pluginJson = files.find(f => f.path.toLowerCase() === '.claude-plugin/plugin.json');
  let config = null;
  try {
    const parsed = JSON.parse(decode(await file(item, pluginJson)));
    config = parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null;
  } catch {
    config = null;
  }
  const out = { hooks: false, loads: false, allowed: new Set(), unreadable: [], config };
  for (const path of skillFiles(files.map(f => f.path), config)) {
    const got = skillBrings(decode(await file(item, files.find(f => f.path === path))));
    if (got === null) {
      out.unreadable.push(path);
      continue;
    }
    out.hooks ||= got.hooks;
    out.loads ||= got.loads;
    if (got.allowed !== null) out.allowed.add(got.allowed);
  }
  return out;
}

/** Runs `job` over `items`, eight at a time, keeping their order. */
async function each(items, job) {
  const out = new Array(items.length);
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const at = next;
      next += 1;
      out[at] = await job(items[at]);
    }
  };
  await Promise.all(Array.from({ length: 8 }, worker));
  return out;
}

async function main() {
  const text = readFileSync(LIST, 'utf8');
  const list = JSON.parse(text);
  if (`${JSON.stringify(list, null, 1)}\n` !== text) throw new Error('the list would not be written back as it is');
  const found = await each(list.items, item => read(item).catch(e => ({ error: e.message })));
  const report = { failed: [], dropped: [], changed: [] };
  const kept = [];
  list.items.forEach((item, i) => {
    const f = found[i];
    if (f.error) return report.failed.push(f.error);
    const allowed = [...f.allowed].sort();
    // What the app refuses whatever the list says, and a downloader allowed unasked: not offered.
    const why =
      (f.config === null && 'a plugin.json that is no JSON object') ||
      (f.unreadable.length && `a front matter the app cannot be sure of: ${f.unreadable.join(', ')}`) ||
      (describes(f.config) && 'commands or skills described in its plugin.json') ||
      ((allowed.length > 64 || !allowed.every(t => plain(t, 2000))) && 'allowed tools the list cannot hold') ||
      (allowed.some(yamlHides) && 'allowed tools YAML could read as others') ||
      (downloads(allowed) && 'a downloader allowed without asking');
    if (why) return report.dropped.push(`${item.id}: ${why}`);
    const has = {
      ...item.has,
      hooks: item.has.hooks || f.hooks,
      monitors: item.has.monitors || experimentalMonitors(f.config),
      loadCommands: f.loads,
    };
    const { has: _, allowedTools: __, ...rest } = item;
    const next = { ...rest, ...(allowed.length ? { allowedTools: allowed } : {}), has };
    const [before, after] = [item, next].map(e => JSON.stringify({ has: e.has, allowedTools: e.allowedTools }));
    if (before !== after) report.changed.push(`${item.id}: ${after}`);
    kept.push(next);
  });
  console.log(JSON.stringify(report, null, 1));
  if (process.argv.includes('--write')) {
    if (report.failed.length) throw new Error('not written: see above');
    writeFileSync(LIST, `${JSON.stringify({ ...list, items: kept }, null, 1)}\n`);
    console.log('written');
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) await main();
