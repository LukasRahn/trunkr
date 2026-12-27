// A releases feed on 127.0.0.1 for the update test (update-test/run.mjs): serves the folder in
// argv[2] on the port in argv[3], so `<folder>/releases/latest/download/latest.yml` and
// `<folder>/releases/download/v<version>/<installer>` answer as GitHub's two URL shapes do
// (crates/update/src/feed.rs). Nothing outside the folder is served. node: builtins only.
import { createServer } from 'node:http'
import { createReadStream, statSync } from 'node:fs'
import { join, resolve, sep } from 'node:path'

const root = resolve(process.argv[2] ?? '.')
const port = Number(process.argv[3] ?? 8765)

createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url ?? '/', 'http://feed').pathname)
  const file = resolve(join(root, path))
  if (!file.startsWith(root + sep)) {
    res.writeHead(403).end()
    return
  }
  try {
    const st = statSync(file)
    if (!st.isFile()) throw new Error('not a file')
    res.writeHead(200, { 'content-length': st.size })
    createReadStream(file).pipe(res)
    console.log(`200 ${path}`)
  } catch {
    res.writeHead(404).end()
    console.log(`404 ${path}`)
  }
}).listen(port, '127.0.0.1', () => console.log(`serving ${root} on http://127.0.0.1:${port}/`))
