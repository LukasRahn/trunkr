<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/lockup.svg">
    <img src="assets/brand/lockup-light.svg" alt="Trunkr" width="420">
  </picture>
</p>

Trunkr is a desktop app for working with coding agents such as Claude Code, Codex and OpenCode.
Your projects stand in the sidebar with their git worktrees, and in each worktree its agents and
terminals. Changes, files and web pages open beside them.

It is written in Rust on [gpui](https://github.com/zed-industries/zed) and
[`alacritty_terminal`](https://github.com/alacritty/alacritty), for Windows, macOS and Linux. Most
of the work and the testing happens on Windows.

## What it does

- **Projects.** A project is a folder, on your computer or on a server. Trunkr finds its git
  worktrees by itself and makes new ones, each with an agent or a terminal in it if you like.
  What is open in each shows as an icon in its row. Point at one for a look at its screen. A new
  worktree gets the files and the command you say once, and "Finish" tidies it up after the merge. A
  project note tells Claude Code and OpenCode at their start what the project is, and Codex can ask
  for it. On a server it reaches Claude Code alone.
- **Just start.** An agent or a terminal opens without a project. Make it one later, whenever you like.
- **Agents.** Trunkr finds the coding agents you have installed and starts them in terminals, as
  they are. For Claude Code, Codex, OpenCode, Gemini CLI and Qoder the sidebar and the pane show
  who works, who needs you and who is done. An agent can show as a chat instead, where you see what
  a turn changed and write to it on a line.
- **Home and overview.** Home lists who needs you, who works and what got done. A chat's question you
  answer right there, a terminal's one click away. One click shows every pane of every project at once,
  with agents and terminals live.
- **Pages.** An agent can make a page, such as a chart, a table or a mockup. It opens beside its
  chat and keeps its versions, which you can lay over each other on Windows. Your notes on it and
  the buttons you press go into the message you write.
- **Accounts.** Claude Code, Codex and OpenCode can each have several accounts, and you pick one
  per agent you start. When a plan reaches its limit, the agent goes on with the same conversation
  under the account with the most room. You have 10 seconds to stop that, and can switch it off.
  Without such an account it goes on once the limit resets, if you say so.
- **Git.** One button always does the next step: commit, push, pull or open a pull request. Tick the
  files that go in, and let Claude write the message if you like. Browse the history, switch
  branches and settle conflicts. All that a branch changed shows in one scroll, where you tick off
  what you have looked at. A note you write on a changed line goes to the agent. Pull requests, their
  comments and their checks need GitHub's `gh`.
- **Files and search.** Edit text, see pictures, and read Markdown as it is meant to look. The search
  finds projects, files, agents and earlier conversations, and the words in a project's files.
- **Browser pane.** Pick an element of the page and send it to an agent, with a note and a picture.
- **Servers.** Terminals, agents, git and files over SSH, with saved passwords and reconnect. "Add
  project" offers the hosts of your SSH config. Copy files over SFTP, and switch on port forwards.
- **Library.** Install MCP servers for Claude Code, Codex, OpenCode and Gemini CLI, skills for
  Claude Code (copied for the others) and plugins for Claude Code. You choose which projects get
  them.
- **Tools for the agents.** An agent can open a pane, a file or a page, run a command on one of
  your servers, or hand work to another agent. Trunkr asks you first.
- **Agents and terminals keep running** when you quit Trunkr or it updates. After a restart of the
  computer the agents go on by themselves, each in its own conversation.
- **Themes.** Twelve pairs of day and night that can change with your system, and some older ones.
  A theme file makes your own.
- **Settings Sync** through an optional account, end-to-end encrypted.
- **Signed updates.**

## Download

The [releases](https://github.com/LukasRahn/trunkr-releases/releases) hold the installer for
Windows and the dmg for macOS (Apple Silicon and Intel). The app updates itself from there.

- **Windows.** The installer has no certificate yet, so Windows may say "Windows protected your PC"
  when you start it. Choose **More info**, then **Run anyway**.
- **macOS.** The Mac app is new and less tried than the one for Windows, and Apple has not checked
  it, so macOS blocks its first start. Drag Trunkr into Applications and open it once. Then open
  **System Settings → Privacy & Security**, scroll down and choose **Open Anyway**.
- **Linux.** Build it from source for now ([Linux packaging](ci/linux/README.md)).

## Build from source

You need git and Rust from [rustup](https://rustup.rs), which fetches the right version by itself,
and besides:

- **Windows:** the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
  with "Desktop development with C++", which brings the Windows SDK, and [Node.js](https://nodejs.org).
- **macOS:** Xcode, or its command line tools alone (`xcode-select --install`). Xcode 26 and later
  bring the compiler for the shaders separately: `xcodebuild -downloadComponent MetalToolchain`.
- **Linux** (the names are Debian's and Ubuntu's; install them first, rustup's own command needs
  curl):

  ```sh
  sudo apt-get install git curl build-essential pkg-config libxkbcommon-x11-dev libx11-xcb-dev \
    libwebkit2gtk-4.1-dev bubblewrap xdg-dbus-proxy mesa-vulkan-drivers
  ```

Then get the source:

```sh
git clone https://github.com/LukasRahn/trunkr
cd trunkr
```

On Windows and macOS:

```sh
node scripts/conpty.mjs target/debug target/release        # Windows: Microsoft's pseudoconsole, once
cargo build --release -p trunkr_askpass -p trunkr_holder   # the helpers, once
cargo run --release -p trunkr                              # Windows, and macOS with Xcode
cargo run --release -p trunkr --features gpui_platform/runtime_shaders   # macOS with the command line tools alone
```

On Linux, the helpers and the app in one go:

```sh
cargo build --release --locked -p trunkr -p trunkr_askpass -p trunkr_holder --features trunkr/webkit
target/release/trunkr
```

The feature `webkit` is the browser panes. On Linux they also need X11 and a working `bubblewrap`
sandbox, which a new Ubuntu may not allow: see [Browser panes](ci/linux/README.md#browser-panes).

The app looks for its helpers next to its own executable: `trunkr-askpass` (stored SSH
passwords) and `trunkr-holder` (agents and terminals that outlive the app). A release build takes a while
and about 5 GB of memory. Tests, the UI gallery, the data folder and measuring:
[docs/development.md](docs/development.md).

<details>
<summary>Keys</summary>

| Windows, Linux | Mac | Action |
|---|---|---|
| Ctrl+K | Cmd+K | Search projects, files, agents and actions |
| Ctrl+Shift+F | Shift+Cmd+F | Search in the files of a project |
| Ctrl+T / Ctrl+W | Cmd+T / Cmd+W | New tab / close tab |
| Ctrl+Shift+N | Shift+Cmd+N | Just start, without a project |
| Ctrl+Tab / Ctrl+Shift+Tab, Ctrl+PgDn / Ctrl+PgUp | the same | Next / previous tab |
| Alt+1 to Alt+9 | Cmd+1 to Cmd+9 | A tab by its number, which it shows while Alt (Cmd) is held |
| Ctrl+Shift+PgDn / Ctrl+Shift+PgUp | the same | Next / previous worktree |
| Alt+S / Alt+E | Cmd+D / Shift+Cmd+D | Split right / down |
| Alt+W | Shift+Cmd+W | Close pane |
| Ctrl+B / Ctrl+J | Cmd+B / Cmd+J | Show / hide the sidebar / the right sidebar |
| Ctrl+Shift+B / Ctrl+Shift+J | Shift+Cmd+B / Shift+Cmd+J | Keyboard into the projects / the right sidebar |
| Ctrl+Shift+A | Shift+Cmd+A | Go round the agents that wait for you or are done |
| Ctrl+Shift+O | Shift+Cmd+O | Overview: all panes of all projects, small |
| Ctrl+Shift+M | Shift+Cmd+M | Messages |
| Shift+Enter | the same | New line in the prompt of Claude Code, Codex or OpenCode |
| Alt+arrows | Alt+Cmd+arrows | Move focus |
| Alt+PgDn / Alt+PgUp | Cmd+PgDn / Cmd+PgUp | Next / previous pane |
| Alt+Enter | Cmd+Enter | Maximize / restore pane |
| Alt+G | Cmd+G | Even out all panes |
| Alt+Shift+arrows | Ctrl+Cmd+arrows | Swap pane with its neighbour |
| select | the same | Copy |
| Ctrl+C with marked text, Ctrl+Shift+C / Ctrl+V, Ctrl+Shift+V | Cmd+C / Cmd+V | Copy / paste |
| right-click | the same | Menu of the text or the link |
| Ctrl+click a link | Cmd+click | Open it the other way: here, or in your browser |
| drag a gap between panes or beside the sidebar | the same | Resize |
| drag a tab | the same | Reorder tabs |
| wheel, Shift+PgUp / Shift+PgDn | the same | Scrollback (10 000 lines) |
| Shift+End / Shift+Home, scrolled up | the same | Newest / oldest line |

Alt is the Option key of a Mac. Settings → Keyboard lists every shortcut, and changes it.

</details>

## Support

- **Questions and ideas:** [Discord](https://discord.gg/cM8n5sAYU3).
- **Bugs:** [open an issue](../../issues/new/choose).
- **Security:** [report it privately](SECURITY.md), never in a public issue.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) first. Everyone taking part follows the
[Code of Conduct](CODE_OF_CONDUCT.md).

## License

[AGPL-3.0-only](LICENSE). The optional account and Settings Sync run on a server that is not part
of this repository. The name Trunkr and the logo are not covered by the AGPL: a changed version
that you give to others needs a [name and a logo of its own](assets/brand/README.md).
