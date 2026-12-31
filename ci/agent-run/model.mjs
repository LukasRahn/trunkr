// A scripted fake model for ci/agent-run/run.sh (#1003): the real Claude Code in the app's panes
// talks to it as to Anthropic's Messages API, Codex as to OpenAI's Responses API and OpenCode as to
// an OpenAI-compatible Chat Completions API, and it plays one scenario per conversation. The two
// OpenAI forms are read into the Messages API's shape, so every scenario reads one way.
//
//   node ci/agent-run/model.mjs <port> <out>
//
// A conversation's scenario is the marker `[[scenario:<name>]]` in its first user message (the
// prompt the pane's agent got, or the brief of a hand_off; Codex sends its context before it).
// Each scenario is a list of steps; the step is the count of the model's turns in the request so
// far, so the model keeps no state and a retried request gets the same answer. A step is a text
// that ends the turn, or a call of one of Trunkr's tools (found in the request's own tool list,
// whatever prefix Claude Code gives it) or of Claude Code's own (Bash: its permission prompt).
// What each of the agent's tool calls came back with is written to <out>/events.jsonl, one line
// each; run.sh checks those lines.
//
// Requests without tools (titles, summaries) get a short text and are not part of a scenario. The
// account of a request is the number of its made-up token (logins.mjs): a step may answer that its
// plan is used up.
// Nothing leaves 127.0.0.1: no real model, account or key.
import fs from 'node:fs'
import http from 'node:http'
import path from 'node:path'
import { stored } from '../names.mjs'

const [port, out] = process.argv.slice(2)
const events = path.join(out, 'events.jsonl')
const log = (entry) => fs.appendFileSync(events, `${JSON.stringify({ at: new Date().toISOString(), ...entry })}\n`)

const text = (content) =>
  typeof content === 'string' ? content : (content ?? []).map((b) => (b.type === 'text' ? b.text : b.type === 'tool_result' ? text(b.content) : '')).join('\n')

// The steps of each scenario. A step is a function of what came back before (`seen`: the results
// so far, oldest first) and of the account that asks, and gives `{ say }`, `{ tool, input }` or
// `{ full: true }`.
// The handle of the helper's pane, from the get_context after the hand_off (its `started_panes`).
const helper = (seen) => {
  const context = seen.filter((r) => r.of === 'get_context').at(-1)
  try {
    return JSON.parse(context.text).started_panes[0].handle
  } catch {
    return 'Helper'
  }
}

// A pane the lead started with run_in_pane, by what its command runs, from the get_context after it.
const started = (seen, script) => {
  const context = seen.filter((r) => r.of === 'get_context').at(-1)
  try {
    return JSON.parse(context.text).started_panes.find((p) => p.command?.includes(script)).handle
  } catch {
    return script
  }
}
// The scripts run.sh writes for the other agents' panes: one line of plain ASCII, as run_in_pane
// takes it.
const run = (script) => ({ tool: 'run_in_pane', input: { command: `bash ${process.env.HOME}/${script}`, cwd: `${process.env.HOME}/work` } })

const scenarios = {
  // The lead agent: its tools reach the app, it names its pane, hands work to a helper,
  // gives it more, and hears when that helper needs the user.
  lead: [
    () => ({ tool: 'get_context', input: {} }),
    () => ({ tool: 'name_pane', input: { name: 'Lead' } }),
    () => ({ tool: 'hand_off', input: { brief: '[[scenario:helper]] Count the files in this folder and say how many.' } }),
    () => ({ tool: 'get_context', input: {} }),
    (seen) => ({ tool: 'wait_for_pane', input: { pane: helper(seen), seconds: 40 } }),
    (seen) => ({ tool: 'send_to_pane', input: { pane: helper(seen), text: 'Now remove the scratch folder.' } }),
    (seen) => ({ tool: 'wait_for_pane', input: { pane: helper(seen), seconds: 40 } }),
    // OpenCode and Codex in panes of their own: OpenCode calls Trunkr's tools and reports its
    // status through Trunkr's plugin, Codex's status is its title (no tools: Codex gets them
    // only on the user's click).
    () => run('opencode.sh'),
    () => run('codex.sh'),
    () => ({ tool: 'get_context', input: {} }),
    (seen) => ({ tool: 'wait_for_pane', input: { pane: started(seen, 'opencode.sh'), seconds: 45 } }),
    // Codex at rest reads as Ready, not Done: what this wait hears is kept, not checked.
    // Open (#1003): whether a wait should hear a Codex pane's Ready as done.
    (seen) => ({ tool: 'wait_for_pane', input: { pane: started(seen, 'codex.sh'), seconds: 20 } }),
    // What OpenCode's and Codex's panes show: their answers, so each read the streamed reply.
    () => ({ tool: 'read_output', input: { lines: 80 } }),
    () => ({ say: 'lead: done' }),
  ],
  // The helper hand_off starts: answers its brief, then wants to run a command, which Claude Code
  // asks the user about (its permission prompt: the pane needs the user).
  helper: [
    () => ({ say: 'helper: 3 files' }),
    () => ({ tool: 'Bash', input: { command: 'rm -rf ./agent-run-scratch', description: 'Remove the scratch folder' } }),
    () => ({ say: 'helper: removed' }),
  ],
  // OpenCode (`opencode run` in a pane): Trunkr's tools reach it, then its turn ends.
  opencode: [
    () => ({ tool: 'get_context', input: {} }),
    () => ({ tool: 'list_projects', input: {} }),
    () => ({ say: 'opencode: done' }),
  ],
  // Codex's TUI in a pane: one turn of text, its title's spinner while it runs.
  codex: [() => ({ say: 'codex: done' })],
  // The switch at a limit: the first account's plan ends after its first turn.
  limit: [
    () => ({ say: 'limit: the first turn' }),
    (_, account) => (account === '1' ? { full: true } : { say: 'limit: went on' }),
  ],
}

// A conversation's scenario: the marker in its first prompt, or in the brief file a hand_off's
// helper is told to read (on this same machine, so the model reads it as the agent would).
const scenarioOf = (messages) => {
  const asked = messages.findIndex((m) => m.role === 'assistant')
  const before = asked < 0 ? messages : messages.slice(0, asked)
  const first = before
    .filter((m) => m.role === 'user')
    .map((m) => text(m.content))
    .join('\n')
  const marker = (t) => t.match(/\[\[scenario:([a-z-]+)\]\]/)?.[1]
  const brief = first.match(/handoff brief at (\S+\.md)/)?.[1]
  if (marker(first) || !brief) return marker(first)
  try {
    return marker(fs.readFileSync(brief, 'utf8'))
  } catch {
    return undefined
  }
}

// A tool's name without the prefix an agent gives Trunkr's: Claude Code's `mcp__<plugin>__`,
// OpenCode's `<server>_`.
const TOOLS = stored('TOOLS_PLUGIN')
const bare = (name) => name.replace(/^mcp__.*__/, '').replace(new RegExp(`^${TOOLS}_`), '')

const parse = (json) => {
  try {
    return JSON.parse(json || '{}')
  } catch {
    return {}
  }
}
// A part list's text (OpenAI's content parts), or the text itself.
const parts = (content) => (typeof content === 'string' ? content : (content ?? []).map((p) => p.text ?? '').join('\n'))
// Adds `block` to the last message when it is `role`'s, else as a new one: the Messages API's
// turns, a role at a time.
const add = (messages, role, block) => {
  const last = messages.at(-1)
  if (last?.role === role) last.content.push(block)
  else messages.push({ role, content: [block] })
}

// OpenCode's Chat Completions request in the Messages API's shape: the system prompt left out, a
// tool's result a user turn's `tool_result`.
function fromChat(j) {
  const messages = []
  for (const m of j.messages ?? []) {
    if (m.role === 'user') add(messages, 'user', { type: 'text', text: parts(m.content) })
    if (m.role === 'assistant') {
      if (parts(m.content)) add(messages, 'assistant', { type: 'text', text: parts(m.content) })
      for (const c of m.tool_calls ?? []) add(messages, 'assistant', { type: 'tool_use', id: c.id, name: c.function?.name ?? '', input: parse(c.function?.arguments) })
      if (!parts(m.content) && !m.tool_calls?.length) add(messages, 'assistant', { type: 'text', text: '' })
    }
    if (m.role === 'tool') add(messages, 'user', { type: 'tool_result', tool_use_id: m.tool_call_id, content: parts(m.content) })
  }
  return { messages, tools: (j.tools ?? []).map((t) => ({ name: t.function?.name ?? t.name })) }
}

// Codex's Responses request in the same shape: its developer and system messages left out, a
// function call the assistant's `tool_use`, its output the user's `tool_result`.
function fromResponses(j) {
  const messages = []
  for (const item of typeof j.input === 'string' ? [{ type: 'message', role: 'user', content: j.input }] : (j.input ?? [])) {
    if (item.type === 'message' && (item.role === 'user' || item.role === 'assistant')) add(messages, item.role, { type: 'text', text: parts(item.content) })
    if (item.type === 'function_call') add(messages, 'assistant', { type: 'tool_use', id: item.call_id, name: item.name, input: parse(item.arguments) })
    if (item.type === 'function_call_output') add(messages, 'user', { type: 'tool_result', tool_use_id: item.call_id, content: parts(item.output) })
  }
  return { messages, tools: (j.tools ?? []).filter((t) => t.type === 'function').map((t) => ({ name: t.name })) }
}

function answer(j, account) {
  const messages = j.messages ?? []
  const name = scenarioOf(messages)
  const steps = scenarios[name]
  if (j.tools?.length && !steps) log({ unknown: text(messages.find((m) => m.role === 'user')?.content).slice(0, 2000) })
  if (!j.tools?.length || !steps) return { say: 'ok' }
  // A scenario's step: the model's turns so far, without the ToolSearch calls it made to load a
  // deferred tool (Claude Code loads MCP tools on demand).
  const searched = (m) => Array.isArray(m.content) && m.content.some((b) => b.type === 'tool_use' && b.name === 'ToolSearch')
  const turn = messages.filter((m) => m.role === 'assistant' && !searched(m)).length
  // Which tool each call was, by its id; every result so far (not ToolSearch's), in order: what
  // the steps read.
  const calls = new Map()
  for (const m of messages) {
    if (m.role === 'assistant' && Array.isArray(m.content)) {
      for (const b of m.content) if (b.type === 'tool_use') calls.set(b.id, bare(b.name))
    }
  }
  const seen = []
  for (const m of messages) {
    if (m.role !== 'user' || typeof m.content === 'string') continue
    for (const b of m.content) {
      const of = calls.get(b.tool_use_id)
      if (b.type === 'tool_result' && of !== 'ToolSearch') seen.push({ of, text: text(b.content), error: Boolean(b.is_error) })
    }
  }
  const last = messages[messages.length - 1]
  // A result may have a message of Claude Code's own behind it.
  const since = messages.slice(messages.findLastIndex((m) => m.role === 'assistant') + 1)
  const results = since.flatMap((m) => (Array.isArray(m.content) ? m.content : [])).filter((b) => b.type === 'tool_result')
  for (const r of results) {
    const of = calls.get(r.tool_use_id)
    if (of !== 'ToolSearch') log({ scenario: name, of, result: text(r.content), error: Boolean(r.is_error) })
  }
  // A new prompt (not a tool's result): what was typed into this claude, as a send_to_pane's line.
  // Its first prompt (Claude Code may send it with context of its own around it).
  if (turn === 0) log({ scenario: name, step: 0, prompt: text(messages.find((m) => m.role === 'user')?.content) })
  else if (!results.length && last?.role === 'user') log({ scenario: name, step: turn, prompt: text(last.content) })
  const step = steps[turn]
  if (!step) return { say: `${name}: no more steps` }
  const next = step(seen, account)
  if (next.full) {
    log({ scenario: name, step: turn, account, full: true })
    return next
  }
  if (!next.tool) {
    log({ scenario: name, step: turn, account, say: next.say })
    return next
  }
  // The tool as this agent names it: Trunkr's carry the plugin's prefix in Claude Code and the
  // server's in OpenCode, Claude Code's own none.
  const offered = j.tools.map((t) => t.name)
  const tool = offered.find((n) => bare(n) === next.tool)
  // Deferred: named in the request (the list of tools to load), loaded through ToolSearch first.
  const lastCall = messages.at(-2)?.content
  const justSearched = Array.isArray(lastCall) && lastCall.some((b) => b.type === 'tool_use' && b.name === 'ToolSearch')
  if (!tool && offered.includes('ToolSearch') && !justSearched) {
    const named = JSON.stringify(j).match(new RegExp(`mcp__[A-Za-z0-9_-]+__${next.tool}\\b`))?.[0]
    const query = `select:${named ?? `mcp__plugin_${TOOLS}_${TOOLS}__${next.tool}`}`
    log({ scenario: name, step: turn, search: query })
    return { tool: 'ToolSearch', input: { query } }
  }
  if (!tool) {
    log({ scenario: name, step: turn, missing: next.tool, offered })
    return { say: `${name}: tool ${next.tool} not offered` }
  }
  log({ scenario: name, step: turn, call: next.tool, input: next.input })
  return { tool, input: next.input }
}

let id = 0

// The reply as Chat Completions' stream (OpenCode).
function chatReply(res, reply) {
  const n = ++id
  const chunk = (choice, extra) =>
    res.write(`data: ${JSON.stringify({ id: `c${n}`, object: 'chat.completion.chunk', created: 1, model: 'fake', choices: choice ? [{ index: 0, ...choice }] : [], ...extra })}\n\n`)
  chunk({ delta: { role: 'assistant', content: '' }, finish_reason: null })
  if (reply.tool) {
    const call = { index: 0, id: `call_${n}`, type: 'function', function: { name: reply.tool, arguments: JSON.stringify(reply.input) } }
    chunk({ delta: { tool_calls: [call] }, finish_reason: null })
  } else chunk({ delta: { content: reply.say }, finish_reason: null })
  chunk({ delta: {}, finish_reason: reply.tool ? 'tool_calls' : 'stop' })
  chunk(null, { usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 } })
  res.end('data: [DONE]\n\n')
}

// The reply as the Responses API's stream (Codex).
function responsesReply(res, reply) {
  const n = ++id
  const ev = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`)
  const response = { id: `resp_${n}`, object: 'response', status: 'in_progress', output: [] }
  ev('response.created', { response })
  const item = reply.tool
    ? { type: 'function_call', id: `fc_${n}`, call_id: `call_${n}`, name: reply.tool, arguments: JSON.stringify(reply.input), status: 'completed' }
    : { type: 'message', id: `msg_${n}`, role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: reply.say, annotations: [] }] }
  ev('response.output_item.added', { output_index: 0, item: reply.tool ? { ...item, arguments: '' } : { ...item, content: [] } })
  if (reply.tool) ev('response.function_call_arguments.delta', { output_index: 0, item_id: item.id, delta: item.arguments })
  else ev('response.output_text.delta', { output_index: 0, content_index: 0, item_id: item.id, delta: reply.say })
  ev('response.output_item.done', { output_index: 0, item })
  const usage = { input_tokens: 1, output_tokens: 1, total_tokens: 2, input_tokens_details: { cached_tokens: 0 }, output_tokens_details: { reasoning_tokens: 0 } }
  ev('response.completed', { response: { ...response, status: 'completed', output: [item], usage } })
  res.end()
}

// What Anthropic's API answers an account whose five hours are used up, for two more hours.
function full(res) {
  const heads = {
    status: 'rejected', 'representative-claim': 'five_hour', reset: String(Math.floor(Date.now() / 1000) + 2 * 3600),
    'overage-status': 'rejected', 'overage-disabled-reason': 'org_level_disabled',
  }
  for (const [name, value] of Object.entries(heads)) res.setHeader(`anthropic-ratelimit-unified-${name}`, value)
  res.writeHead(429, { 'content-type': 'application/json', 'x-should-retry': 'false' })
  res.end(JSON.stringify({ type: 'error', error: { type: 'rate_limit_error', message: "This request would exceed your account's rate limit." } }))
}

http
  .createServer((req, res) => {
    let body = ''
    req.on('data', (c) => (body += c))
    req.on('end', () => {
      const form = req.url.startsWith('/v1/chat/completions') ? 'chat' : req.url.startsWith('/v1/responses') ? 'responses' : 'messages'
      if (form === 'messages' && (!req.url.startsWith('/v1/messages') || req.url.includes('count_tokens'))) {
        res.writeHead(200, { 'content-type': 'application/json' })
        return res.end('{"input_tokens":1}')
      }
      let reply
      try {
        const j = JSON.parse(body)
        const account = /not-a-token-(\d)/.exec(req.headers.authorization)?.[1]
        reply = answer(form === 'chat' ? fromChat(j) : form === 'responses' ? fromResponses(j) : j, account)
      } catch (e) {
        log({ crash: String(e?.stack ?? e) })
        reply = { say: 'fake model error' }
      }
      if (reply.full) return full(res)
      res.writeHead(200, { 'content-type': 'text/event-stream' })
      if (form === 'chat') return chatReply(res, reply)
      if (form === 'responses') return responsesReply(res, reply)
      const ev = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`)
      const usage = { input_tokens: 1, output_tokens: 1, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 }
      const model = JSON.parse(body).model
      ev('message_start', { message: { id: `m${++id}`, type: 'message', role: 'assistant', model, content: [], stop_reason: null, stop_sequence: null, usage } })
      if (reply.tool) {
        ev('content_block_start', { index: 0, content_block: { type: 'tool_use', id: `toolu_${id}`, name: reply.tool, input: {} } })
        ev('content_block_delta', { index: 0, delta: { type: 'input_json_delta', partial_json: JSON.stringify(reply.input) } })
      } else {
        ev('content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
        ev('content_block_delta', { index: 0, delta: { type: 'text_delta', text: reply.say } })
      }
      ev('content_block_stop', { index: 0 })
      ev('message_delta', { delta: { stop_reason: reply.tool ? 'tool_use' : 'end_turn', stop_sequence: null }, usage: { output_tokens: 1 } })
      ev('message_stop', {})
      res.end()
    })
  })
  .listen(Number(port), '127.0.0.1', () => console.log(`fake model on ${port}`))
