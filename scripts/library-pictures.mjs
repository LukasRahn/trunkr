// The Library's pictures: writes crates/app/src/library_pictures.txt, one symbol for each that
// crates/core/src/library_looks.txt and library_look.rs name, and one logo for each logo there.
//
//   npm pack simple-icons lucide-static   (then unpack each)
//   node scripts/library-pictures.mjs <simple-icons folder> <lucide-static folder>
//
// A logo goes into library_looks.txt only when its owner's published rules allow showing it to name
// the product: the icon set's licence covers its files, not the marks.
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [logos, symbols] = process.argv.slice(2);
if (!symbols) throw new Error('usage: library-pictures.mjs <simple-icons folder> <lucide-static folder>');
const core = new URL('../crates/core/src/', import.meta.url);
const looks = readFileSync(new URL('library_looks.txt', core), 'utf8').trim().split(/\r?\n/);
const topics = readFileSync(new URL('library_look.rs', core), 'utf8');

const wanted = { symbol: new Set(), logo: new Set() };
for (const line of looks) {
  const [, , , symbol, logo] = line.split('|');
  wanted.symbol.add(symbol.split('#')[0]);
  if (logo) wanted.logo.add(logo);
}
for (const [, symbol] of topics.matchAll(/=> \("\w+", "[^"]+", "([\w-]+)", 0x/g)) wanted.symbol.add(symbol);

const slug = (title) =>
  title.toLowerCase().replaceAll('+', 'plus').replaceAll('.', 'dot').replaceAll('&', 'and').replace(/[^a-z0-9]/g, '');
const colours = new Map(
  JSON.parse(readFileSync(join(logos, 'data/simple-icons.json'), 'utf8')).map((i) => [i.slug ?? slug(i.title), i.hex]),
);

const lines = [];
for (const name of [...wanted.symbol].sort()) {
  const svg = readFileSync(join(symbols, 'icons', `${name}.svg`), 'utf8')
    .replace(/<!--.*?-->/gs, '')
    .replace(/<svg[^>]*>/, '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">')
    .replace(/\s*\n\s*/g, '')
    .trim();
  lines.push(`symbol|${name}||${svg}`);
}
for (const name of [...wanted.logo].sort()) {
  // Figma's comes in its own colours or in black and white: white or black it is.
  const colour = name === 'figma' ? '000000' : colours.get(name);
  if (!colour) throw new Error(`no colour for ${name}`);
  const svg = readFileSync(join(logos, 'icons', `${name}.svg`), 'utf8')
    .replace(/<title>.*?<\/title>/, '')
    .replace(/ role="img"/, '')
    .trim();
  lines.push(`logo|${name}|${colour}|${svg}`);
}
writeFileSync(new URL('../crates/app/src/library_pictures.txt', import.meta.url), `${lines.join('\n')}\n`);
console.log(`${wanted.symbol.size} symbols, ${wanted.logo.size} logos`);
