// What ci/agent-run/run.sh checks (#1003, #1008): the fake model's events.jsonl, the fake
// Discord's discord.jsonl, the chimes in played/ and the fake proxy's proxy.jsonl.
//
//   node ci/agent-run/check.mjs <out>
// Prints one line per check ("ok" / "FAIL"); exit 1 when one failed.
import fs from 'node:fs'
import path from 'node:path'

const [out] = process.argv.slice(2)
const events = fs
  .readFileSync(path.join(out, 'events.jsonl'), 'utf8')
  .split('\n')
  .filter(Boolean)
  .map((l) => JSON.parse(l))
const of = (scenario) => events.filter((e) => e.scenario === scenario)
// What the lead's `n`th call of `tool` came back with (0: its first).
const result = (tool, n = 0) => of('lead').filter((e) => e.of === tool && 'result' in e)[n]
let failed = 0
const check = (ok, what, detail) => {
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}${ok || detail === undefined ? '' : `: ${JSON.stringify(detail)}`}`)
  if (!ok) failed++
}

check(!events.some((e) => e.crash), 'the fake model never crashed', events.find((e) => e.crash))
check(!events.some((e) => e.missing), "every tool a scenario calls was offered to the pane's claude", events.find((e) => e.missing))
const context = result('get_context')
check(context && !context.error && /"kind"/.test(context.result), "get_context answers with the agent's tab", context)
check(result('name_pane') && !result('name_pane').error, 'name_pane names its own pane without a card', result('name_pane'))
const parsed = (e) => {
  try {
    return JSON.parse(e.result)
  } catch {
    return {}
  }
}
const named = parsed(result('get_context', 1))
check(named.pane?.name === 'Lead' && named.tab === 'Lead', 'the pane and its tab have the name the agent gave', { pane: named.pane, tab: named.tab })
check(result('hand_off') && !result('hand_off').error, 'hand_off starts a helper', result('hand_off'))
const started = result('get_context', 1)
check(started && /"started_panes":\[\{"name"/.test(started.result), "get_context lists the helper among the panes the agent started", started)
const helperStart = of('helper').find((e) => e.step === 0 && e.prompt !== undefined)
check(helperStart && /handoff brief at \S+\.md/.test(helperStart.prompt), "the helper's claude is told to read the brief", helperStart)
check(result('wait_for_pane') && /done/i.test(result('wait_for_pane').result), 'wait_for_pane hears the helper done', result('wait_for_pane'))
check(result('send_to_pane') && !result('send_to_pane').error, 'send_to_pane gives the helper more work', result('send_to_pane'))
const sent = of('helper').find((e) => e.step === 1 && e.prompt !== undefined)
check(sent && sent.prompt.includes('Now remove the scratch folder'), "the helper's claude got the sent line", sent)
check(result('wait_for_pane', 1) && /needs the user|needs you|waits for the user/i.test(result('wait_for_pane', 1).result), 'wait_for_pane hears the helper needing the user (its permission prompt)', result('wait_for_pane', 1))

// All of these statuses came through the hook, in a pane without Node.js.
const node = fs.readFileSync(path.join(out, 'node.txt'), 'utf8').trim()
check(node === 'none', "the agents' panes had no Node.js on their PATH", node)

// OpenCode and Codex in panes the lead started with run_in_pane.
for (const [n, agent] of [[0, 'OpenCode'], [1, 'Codex']]) {
  check(result('run_in_pane', n) && !result('run_in_pane', n).error, `run_in_pane starts ${agent} in a pane`, result('run_in_pane', n))
}
const openContext = of('opencode').find((e) => e.of === 'get_context' && 'result' in e)
check(openContext && !openContext.error && /"kind"/.test(openContext.result), "Trunkr's tools reach OpenCode in its pane (get_context)", openContext)
// None is saved here: its own tab, and the agents in it, are in no project.
const openList = of('opencode').find((e) => e.of === 'list_projects' && 'result' in e)
const running = openList && !openList.error ? parsed(openList) : {}
check(running.this_tab_is_in_a_project === false && running.other_tabs?.agents?.length > 1, 'OpenCode reads what runs in which project (list_projects)', openList)
check(of('opencode').some((e) => e.say === 'opencode: done'), 'OpenCode ran its scenario to the end')
// `opencode run` quits after its turn: Trunkr's plugin says done, then idle as it ends, so a wait
// hears either. A pane that reports nothing would be "No agent reports".
const openWait = result('wait_for_pane', 2)
check(openWait && /is done|has ended/.test(openWait.result), "wait_for_pane hears OpenCode's status through Trunkr's plugin", openWait)
// Once only: a Codex that cannot read the stream asks again, and each ask is answered anew.
check(of('codex').filter((e) => e.say === 'codex: done').length === 1, 'Codex in its pane ran its turn against the fake model', of('codex').filter((e) => e.say))
// Logged when the model answers, before a byte streams: the panes must show the answers too.
const shown = result('read_output')
check(shown && /opencode: done/.test(shown.result) && /codex: done/.test(shown.result), "OpenCode's and Codex's panes show the streamed answers (read_output)", shown)
const codexWait = result('wait_for_pane', 3)
check(codexWait && !codexWait.error, "wait_for_pane finds Codex's pane by its handle, though another program runs there by now", codexWait)
// Codex at rest reads as Ready, which a wait does not count as done: kept for the record.
console.log(`info what wait_for_pane hears of Codex after its turn: ${JSON.stringify(result('wait_for_pane', 3)?.result)}`)
check(of('lead').some((e) => e.say === 'lead: done'), 'the lead ran its scenario to the end')

const lines = (file) => {
  try {
    return fs.readFileSync(path.join(out, file), 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l))
  } catch {
    return []
  }
}
const outside = lines('proxy.jsonl')
check(outside.length === 0, 'nothing asked a host but 127.0.0.1 (the fake proxy got no request)', outside.slice(0, 5))
// Codex's pane has a fake proxy of its own: its tip of the day, which no config switches off, is
// all it may ask for (and is refused too).
const codexOut = lines('proxy-codex.jsonl').filter((e) => !(e.method === 'CONNECT' && e.url === 'raw.githubusercontent.com:443'))
check(codexOut.length === 0, 'Codex asked no host but for its tip of the day (refused)', codexOut.slice(0, 5))
// Claude Code with a login (made up here) asks Anthropic's server for more than its model.
const limitOut = lines('proxy-limit.jsonl').filter((e) => !(e.method === 'CONNECT' && e.url === 'api.anthropic.com:443'))
check(limitOut.length === 0, "the made-up logins' Claude Code asked no host but Anthropic's (refused)", limitOut.slice(0, 5))

// Discord (#1008): what the app told the fake Discord.
const discord = lines('discord.jsonl')
const activities = discord.filter((e) => 'activity' in e).map((e) => e.activity?.details)
check(discord.some((e) => e.handshake), 'the app said hello to the fake Discord', discord[0])
// Counts go out at most every 15 s (the app's discord THROTTLE): a short phase may never show.
check(/^1 Tab · 1 Pane\b/.test(activities[0] ?? ''), "Discord's first presence counts the lead's one pane", activities)
check(/^1 Tab · 4 Panes\b/.test(activities.at(-1) ?? ''), "Discord's last presence counts the helper's, OpenCode's and Codex's panes too", activities)

check(activities.some((a) => /working$/.test(a ?? '')), 'the lead counts as working while its turn runs', activities)

// The switch at a limit: the second start's scenario passed, and both accounts asked the model for
// the same conversation, which began under the first.
const script = fs.existsSync(path.join(out, 'limit/script.txt')) ? fs.readFileSync(path.join(out, 'limit/script.txt'), 'utf8').trim().split('\n') : []
check(/^ok +all /.test(script.at(-1) ?? ''), 'a pane at its limit says so and goes on under the other account (limit/script.txt)', script.at(-1))
const asked = of('limit').filter((e) => e.account).map((e) => `${e.account} ${e.full ? 'full' : e.say}`)
check(asked[0] === '1 limit: the first turn' && asked.includes('1 full') && asked.at(-1) === '2 limit: went on', 'the conversation of the full account went on under the second', asked)

// The sounds (#1008): what the fake paplay was given, by when.
const playedDir = path.join(out, 'played')
const played = (fs.existsSync(playedDir) ? fs.readdirSync(playedDir) : [])
  .sort()
  .map((name) => ({ at: Number(name.split('-')[0]), sound: name.replace(/^\d+-sound-|\.wav$/g, ''), file: path.join(playedDir, name) }))
const at = (e) => (e ? Date.parse(e.at) : NaN)
const helperAsks = at(of('helper').find((e) => e.call === 'Bash'))
check(played.some((p) => p.sound === 'needsYou' && p.at > helperAsks), 'the helper needing the user plays "needs you"', played)
const leadDone = at(of('lead').find((e) => e.say === 'lead: done'))
const late = played.filter((p) => p.at > leadDone)
// Not checked: under Xvfb without a window manager the app's window is never active (gpui's
// activate is not implemented on Linux), so no pane counts as looked at and the lead's Done
// chimes. An earlier run passed only because the one-chime-a-second limit swallowed it.
console.log(`info what played after the lead's done (its window is never active here): ${JSON.stringify(late.map((p) => p.sound))}`)
// The two chimes as played: 16-bit mono PCM after a 44-byte header.
const peak = (file) => {
  const pcm = fs.readFileSync(file).subarray(44)
  let max = 0
  for (let i = 0; i + 1 < pcm.length; i += 2) max = Math.max(max, Math.abs(pcm.readInt16LE(i)))
  return max
}
const chime = (id) => played.find((p) => p.sound === id)
const [needs, done] = [chime('needsYou'), chime('done')]
check(needs && done && !fs.readFileSync(needs.file).equals(fs.readFileSync(done.file)), 'the two chimes differ', played)
for (const c of [needs, done].filter(Boolean)) {
  const p = peak(c.file)
  check(p > 3000 && p < 32000, `"${c.sound}" is neither silent nor clipped`, { peak: p })
}
process.exit(failed ? 1 : 0)
