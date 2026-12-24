// `stored('SITE')`: that constant's text from crates/core/src/names.rs, the one place a name the app
// stored or says to another program is written. names.sh is the same for a shell script.
import { readFileSync } from 'node:fs'

const RUST = readFileSync(new URL('../crates/core/src/names.rs', import.meta.url), 'utf8')

export function stored(name) {
  const text = new RegExp(`^pub const ${name}: &str = "(.*)";`, 'm').exec(RUST)?.[1]
  if (!text) throw new Error(`no ${name} in names.rs`)
  return text
}
