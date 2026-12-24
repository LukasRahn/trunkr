// A fake Anthropic API for ci/library-run/run.sh (as scripts/claude-profile-probe.mjs): it answers
// `claude -p` with one short text and writes each request that offers tools to
// <out>/request-<n>.json, which is what would reach the model.
//
//   node ci/library-run/api.mjs <port> <out>
import fs from 'node:fs'
import http from 'node:http'
import path from 'node:path'

const [port, out] = process.argv.slice(2)
let n = 0
http
  .createServer((req, res) => {
    let body = ''
    req.on('data', (c) => (body += c))
    req.on('end', () => {
      console.log(req.method, req.url, body.length)
      if (!req.url.startsWith('/v1/messages') || req.url.includes('count_tokens')) {
        res.writeHead(200, { 'content-type': 'application/json' })
        return res.end('{"input_tokens":1}')
      }
      const j = JSON.parse(body)
      if (j.tools?.length) fs.writeFileSync(path.join(out, `request-${++n}.json`), JSON.stringify(j, null, 1))
      res.writeHead(200, { 'content-type': 'text/event-stream' })
      const ev = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`)
      const usage = { input_tokens: 1, output_tokens: 1, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }
      const message = { id: 'm', type: 'message', role: 'assistant', model: j.model, content: [], stop_reason: null, stop_sequence: null, usage }
      ev('message_start', { message })
      ev('content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
      ev('content_block_delta', { index: 0, delta: { type: 'text_delta', text: 'ok from the fake API' } })
      ev('content_block_stop', { index: 0 })
      ev('message_delta', { delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } })
      ev('message_stop', {})
      res.end()
    })
  })
  .listen(Number(port), '127.0.0.1', () => console.log(`fake API on ${port}`))
