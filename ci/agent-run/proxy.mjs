// The only way out for ci/agent-run/run.sh (#1003): HTTP(S)_PROXY of the app and its panes names
// this, so a request to any host but 127.0.0.1 lands here, is refused, and goes into
// <out>/proxy.jsonl (or the file named), which check.mjs wants empty (Codex's pane has one of its
// own, proxy-codex.jsonl, for its tip of the day, and so has the switch at a limit, proxy-limit.jsonl).
//
//   node ci/agent-run/proxy.mjs <port> <out> [file]
import fs from 'node:fs'
import http from 'node:http'
import path from 'node:path'

const [port, out, file = 'proxy.jsonl'] = process.argv.slice(2)
const log = (entry) => fs.appendFileSync(path.join(out, file), `${JSON.stringify({ at: new Date().toISOString(), ...entry })}\n`)
const server = http.createServer((req, res) => {
  log({ method: req.method, url: req.url })
  res.writeHead(403).end()
})
server.on('connect', (req, socket) => {
  // A client that drops the connection first must not end the proxy.
  socket.on('error', () => {})
  log({ method: 'CONNECT', url: req.url })
  socket.end('HTTP/1.1 403 Forbidden\r\n\r\n')
})
server.listen(Number(port), '127.0.0.1', () => console.log(`fake proxy on ${port}`))
