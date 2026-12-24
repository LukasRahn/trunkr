// library-fields.mjs reads a skill or a command, and picks a plugin's skills and commands, as the
// install does (crates/core/src/library_items.rs): both run the cases of library_checks.json.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { describes, downloads, experimentalMonitors, skillBrings, skillFiles, yamlHides } from './library-fields.mjs';

const cases = JSON.parse(readFileSync(new URL('../crates/core/src/library_checks.json', import.meta.url), 'utf8'));

test('a skill or a command reads as the install reads it', () => {
  for (const { text, brings } of cases.brings) assert.deepEqual(skillBrings(text), brings, JSON.stringify(text));
});

test('an allowed-tools value YAML could read as other tools counts as the install counts it', () => {
  for (const { value, hides } of cases.hides) assert.equal(yamlHides(value), hides, JSON.stringify(value));
});

test("a plugin's skills and commands are the files the install reads", () => {
  for (const { config, paths, read } of cases.files) assert.deepEqual(skillFiles(paths, config), read, JSON.stringify(config));
});

test('what the install refuses whole or counts as monitors', () => {
  assert.equal(describes({ commands: { c: { source: './c.md' } } }), true);
  assert.equal(describes({ commands: ['./c.md'], skills: './s' }), false);
  assert.equal(describes(null), false);
  for (const [config, monitors] of [
    [{ experimental: { monitors: [] } }, true],
    [{ experimental: [] }, true],
    [{ experimental: {} }, false],
    [{}, false],
  ]) {
    assert.equal(experimentalMonitors(config), monitors, JSON.stringify(config));
  }
});

test('a plugin that lets Claude run a downloader without asking is not offered (#945)', () => {
  for (const [allowed, fetches] of [
    [['Bash(curl:*)'], true],
    [['Read', 'Bash(IRM:*)'], true],
    [['Bash(Invoke-WebRequest *)'], true],
    [['Bash(curly:*)', 'Bash(git:*)'], false],
    [[], false],
  ]) {
    assert.equal(downloads(allowed), fetches, JSON.stringify(allowed));
  }
});
