// A fake Discord for ci/agent-run/run.sh (#1008): the local RPC socket a debug build dials when
// MANIFOLD_DISCORD_IPC names it. It answers the handshake with READY, answers each SET_ACTIVITY,
// and writes every activity it got to <out>/discord.jsonl, which check.mjs reads.
//
//   node ci/agent-run/discord.mjs <socket path> <out>
// Frames as the app's crates/discord/src/frame.rs: opcode and length, both i32 little-endian.
import fs from 'node:fs'
import net from 'node:net'
import path from 'node:path'

const [socket, out] = process.argv.slice(2)
const HANDSHAKE = 0
const FRAME = 1
const PING = 3
const PONG = 4
const log = (entry) => fs.appendFileSync(path.join(out, 'discord.jsonl'), `${JSON.stringify({ at: new Date().toISOString(), ...entry })}\n`)
const encode = (op, data) => {
  const body = Buffer.from(JSON.stringify(data))
  const head = Buffer.alloc(8)
  head.writeInt32LE(op, 0)
  head.writeInt32LE(body.length, 4)
  return Buffer.concat([head, body])
}

fs.rmSync(socket, { force: true })
net
  .createServer((conn) => {
    let buf = Buffer.alloc(0)
    conn.on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk])
      while (buf.length >= 8) {
        const op = buf.readInt32LE(0)
        const len = buf.readInt32LE(4)
        if (buf.length < 8 + len) break
        const data = JSON.parse(buf.subarray(8, 8 + len).toString('utf8'))
        buf = buf.subarray(8 + len)
        if (op === HANDSHAKE) {
          log({ handshake: data.client_id ? 'client id' : 'none' })
          conn.write(encode(FRAME, { cmd: 'DISPATCH', evt: 'READY', data: { v: 1, user: { id: '1', username: 'agent-run' } } }))
        } else if (op === FRAME && data.cmd === 'SET_ACTIVITY') {
          log({ activity: data.args?.activity ?? null })
          conn.write(encode(FRAME, { cmd: 'SET_ACTIVITY', nonce: data.nonce, evt: null, data: data.args?.activity ?? null }))
        } else if (op === PING) {
          conn.write(encode(PONG, data))
        }
      }
    })
    conn.on('error', () => {})
  })
  .listen(socket, () => console.log(`fake Discord on ${socket}`))
