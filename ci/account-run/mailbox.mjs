// The mail sink of the account run (#1006): prints what the last mail to an address holds, as a
// user reads it there. `code`: the password reset's 6 digits; `link`: the confirmation link.
// Exit 1 while there is none.
//
//   node mailbox.mjs <mail.jsonl> <to> code|link
import { readFileSync } from 'node:fs'

const [file, to, kind] = process.argv.slice(2)
const pattern = kind === 'code' ? /^ {4}(\d{6})$/m : /(http:\/\/127\.0\.0\.1:\d+\/v1\/email\/confirm\?t=[\w-]+)/
const mails = readFileSync(file, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l))
const found = mails.filter((m) => m.to === to).map((m) => pattern.exec(m.text)?.[1]).filter(Boolean).at(-1)
if (!found) process.exit(1)
process.stdout.write(found)
