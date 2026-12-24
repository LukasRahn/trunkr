// Signs the release manifest (Electron's scripts/sign-release.mjs at 1d9af70f, #425): a
// `releaseSignature:` line in latest.yml attests { version, sha512, size } of the installer under
// the Ed25519 key in UPDATE_SIGNING_KEY. Both apps check it against the keys built in
// (crates/update/src/keys.rs here, update-pubkey.ts there) before anything installs, fail closed.
//
// The release splits it in three, so the job with the key unpacks nothing the build packed (#413):
//   build:   node ci/installer/sign-release.mjs --fields dist/latest.yml   -> sha512, size outputs
//   sign:    node ci/installer/sign-release.mjs --token     (TAG, RELEASE_SHA512, RELEASE_SIZE) -> token
//   publish: node ci/installer/sign-release.mjs --append dist/latest.yml  (RELEASE_TOKEN)
// The update test signs in place: node ci/installer/sign-release.mjs <dir>/latest.yml
//
// The sha512 and size come from the installer ON DISK and must match what electron-builder wrote
// into the manifest. The fresh token must verify against the keys the client ships, read as text
// out of keys.rs: a token no shipped key accepts would strand every install with no remote fix.
// UPDATE_TEST_PUBKEY (a PEM) replaces that list, for the update test's throwaway key only.
//
// node: builtins only, no third-party import: this process holds the private key, and the job that
// runs it installs nothing.
import { createHash, createPrivateKey, createPublicKey, sign as edSign, verify as edVerify } from 'node:crypto'
import { appendFileSync, readFileSync, writeFileSync, statSync, realpathSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

export function buildManifestToken(privateKeyPem, manifest) {
  const key = createPrivateKey(privateKeyPem)
  const body = Buffer.from(JSON.stringify({ version: manifest.version, sha512: manifest.sha512, size: manifest.size }), 'utf8')
  const sig = edSign(null, body, key)
  if (!edVerify(null, body, createPublicKey(key), sig)) throw new Error('self-verification of the freshly signed manifest failed')
  return `${body.toString('base64url')}.${sig.toString('base64url')}`
}

// The PEM must be a whole Rust string literal, as keys.rs writes it, so a PEM in a comment cannot
// widen the accepted set. A reformat yields nothing, and the release refuses.
const PEM_STRING_LITERAL = /"(-----BEGIN PUBLIC KEY-----\r?\n[A-Za-z0-9+/=\s]+?-----END PUBLIC KEY-----\r?\n?)"/g
// Only the keys the client checks against: the initializer of PROD_UPDATE_PUBKEYS_PEM. keys.rs
// also holds other PEMs (its tests carry the account ticket's key), and a token one of THOSE
// accepts must refuse the release, not strand every install.
const PROD_KEYS_CONST = /pub const PROD_UPDATE_PUBKEYS_PEM: \[&str; \d+\] = \[([^\]]*)\];/

export function extractPublicKeyPems(rustText) {
  const list = PROD_KEYS_CONST.exec(rustText)
  return list ? [...list[1].matchAll(PEM_STRING_LITERAL)].map((m) => m[1]) : []
}

export function verifyTokenWithPems(token, pems) {
  const parts = token.split('.')
  if (parts.length !== 2) return false
  const body = Buffer.from(parts[0], 'base64url')
  const sig = Buffer.from(parts[1], 'base64url')
  if (body.length === 0 || sig.length === 0) return false
  for (const pem of pems) {
    try {
      if (edVerify(null, body, createPublicKey(pem), sig)) return true
    } catch {
      // Not a usable Ed25519 key: the next one.
    }
  }
  return false
}

// A second line would make electron-updater's YAML parser throw on every Electron client.
export function appendReleaseSignature(yamlText, token) {
  if (/^releaseSignature:/m.test(yamlText)) throw new Error('latest.yml already carries a releaseSignature line')
  return `${yamlText.replace(/\n*$/, '\n')}releaseSignature: ${token}\n`
}

const TOP_VERSION = /^version:[ \t]*(.+?)[ \t]*$/m
const TOP_PATH = /^path:[ \t]*(.+?)[ \t]*$/m
const TOP_SHA512 = /^sha512:[ \t]*(.+?)[ \t]*$/m
const FILES_BLOCK = /^files:[ \t]*\r?\n((?:[ \t]+[^\r\n]*\r?\n?)+)/m
const ITEM_URL = /^[ \t]*(?:-[ \t]*)?url:[ \t]*(.+?)[ \t]*$/m
const ITEM_SHA512 = /^[ \t]*(?:-[ \t]*)?sha512:[ \t]*(.+?)[ \t]*$/m
const ITEM_SIZE = /^[ \t]*(?:-[ \t]*)?size:[ \t]*(\d+)[ \t]*$/m
const unquote = (v) => v.replace(/^['"]/, '').replace(/['"]$/, '')
const scalar = (text, re) => { const m = re.exec(text); return m ? unquote(m[1]) : null }

function firstFileEntry(yamlText) {
  const block = FILES_BLOCK.exec(yamlText)
  if (!block) return { url: null, sha512: null, size: null }
  const first = block[1].split(/^(?=[ \t]*-[ \t])/m).find((s) => s.trim().length > 0) ?? ''
  const size = ITEM_SIZE.exec(first)
  return { url: scalar(first, ITEM_URL), sha512: scalar(first, ITEM_SHA512), size: size ? Number(size[1]) : null }
}

export function readFeedManifest(yamlText) {
  const file = firstFileEntry(yamlText)
  const version = scalar(yamlText, TOP_VERSION)
  const path = scalar(yamlText, TOP_PATH) ?? file.url
  const sha512 = file.sha512 ?? scalar(yamlText, TOP_SHA512)
  const size = Number.isFinite(file.size) ? file.size : null
  if (!version || !path || !sha512 || !size) throw new Error('latest.yml is missing version/path/sha512/size')
  return { version, path, sha512, size }
}

const REPO_ROOT = dirname(dirname(dirname(fileURLToPath(import.meta.url))))
const CLIENT_KEYS_RS = join(REPO_ROOT, 'crates', 'update', 'src', 'keys.rs')

// What a token attests, each field in the one shape a release has. In the release sha512 and size
// come from the build job, which ran third-party code: the job with the key takes nothing looser.
export function releaseFields({ version, sha512, size }) {
  // A refused value is never printed: in the log, any part of it could read as a workflow command.
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error('the version is not X.Y.Z')
  if (!/^[A-Za-z0-9+/]{86}==$/.test(sha512)) throw new Error('the sha512 is not 64 bytes in base64')
  if (!/^[1-9]\d{0,11}$/.test(String(size))) throw new Error('the size is not a number of bytes')
  return { version, sha512, size: Number(size) }
}

// The installer's fields, from the manifest beside it and its bytes on disk, which must agree.
export function checkedArtifact(yamlPath) {
  const feed = readFeedManifest(readFileSync(yamlPath, 'utf8'))
  const artifactPath = join(dirname(yamlPath), feed.path)
  const sha512 = createHash('sha512').update(readFileSync(artifactPath)).digest('base64')
  const size = statSync(artifactPath).size
  if (sha512 !== feed.sha512) throw new Error(`sha512 of ${artifactPath} does not match ${yamlPath}: refusing to sign`)
  if (size !== feed.size) throw new Error(`size of ${artifactPath} (${size}) does not match ${yamlPath} (${feed.size}): refusing to sign`)
  return releaseFields({ version: feed.version, sha512, size })
}

// The fields a token attests, read back. It comes from the signing job, never from the build.
export function tokenFields(token) {
  if (!/^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(token)) throw new Error('RELEASE_TOKEN is not a release token')
  return releaseFields(JSON.parse(Buffer.from(token.split('.')[0], 'base64url').toString('utf8')))
}

// The token goes into the manifest only when it attests exactly the installer beside it.
export function appendChecked(yamlPath, token) {
  const fields = checkedArtifact(yamlPath)
  if (JSON.stringify(tokenFields(token)) !== JSON.stringify(fields)) {
    throw new Error(`the token does not attest ${fields.version} as ${yamlPath} and its installer have it: refusing to publish`)
  }
  writeFileSync(yamlPath, appendReleaseSignature(readFileSync(yamlPath, 'utf8'), token), 'utf8')
}

function signFields(fields) {
  const key = process.env.UPDATE_SIGNING_KEY
  if (!key || key.trim().length === 0) {
    throw new Error('UPDATE_SIGNING_KEY is not set: refusing to release an unsigned manifest, which every client refuses.')
  }
  const token = buildManifestToken(key, fields)
  const testKey = process.env.UPDATE_TEST_PUBKEY
  const pems = testKey ? [testKey] : extractPublicKeyPems(readFileSync(CLIENT_KEYS_RS, 'utf8'))
  if (pems.length === 0) throw new Error(`no public key could be read out of ${CLIENT_KEYS_RS}: refusing to sign a release no client could verify`)
  if (!verifyTokenWithPems(token, pems)) {
    throw new Error(`the signed manifest verifies against none of the ${pems.length} key(s) the client ships: UPDATE_SIGNING_KEY is not a key this release trusts`)
  }
  return token
}

// A step's outputs, one `name=value` line each: every value here is one line of a fixed shape.
function output(values) {
  if (!process.env.GITHUB_OUTPUT) throw new Error('GITHUB_OUTPUT is not set: run in a workflow step')
  appendFileSync(process.env.GITHUB_OUTPUT, Object.entries(values).map(([k, v]) => `${k}=${v}\n`).join(''))
}

function main() {
  const [arg, file] = process.argv.slice(2)
  // `--check-keys`: that the keys.rs parse still finds the shipped keys, without signing anything.
  if (arg === '--check-keys') {
    const found = extractPublicKeyPems(readFileSync(CLIENT_KEYS_RS, 'utf8')).length
    console.log(`${found} public key(s) in ${CLIENT_KEYS_RS}`)
    process.exit(found > 0 ? 0 : 1)
  }
  if (arg === '--fields') {
    const { version, sha512, size } = checkedArtifact(file)
    output({ sha512, size })
    console.log(`${file}: ${version}, ${size} bytes`)
  } else if (arg === '--token') {
    // The version is the tag's, which the guard checked: the build hands on only the bytes' numbers.
    const version = (process.env.TAG ?? '').replace(/^v/, '')
    output({ token: signFields(releaseFields({ version, sha512: process.env.RELEASE_SHA512, size: process.env.RELEASE_SIZE })) })
    console.log(`signed ${version}`)
  } else if (arg === '--append') {
    appendChecked(file, process.env.RELEASE_TOKEN ?? '')
    console.log(`${file} carries the token for its installer`)
  } else {
    const yamlPath = arg ?? join('dist', 'latest.yml')
    appendChecked(yamlPath, signFields(checkedArtifact(yamlPath)))
    console.log(`signed ${yamlPath}${process.env.UPDATE_TEST_PUBKEY ? ' with the test key' : ''}`)
  }
}

// Only when run, not when imported. Both sides resolved, as node resolves this file's own URL.
if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) main()
