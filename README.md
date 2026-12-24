<p align="center">
  <img src="assets/banner.png" alt="Manifold: run Claude Code, Codex and OpenCode side by side in one window" width="800">
</p>

Manifold is a native terminal workspace for running AI coding agents and shells side by side:
tabs, splits and workspaces, git worktrees, SSH and SFTP, and a live status of every Claude Code,
Codex or OpenCode session. Written in Rust on [gpui](https://github.com/zed-industries/zed) and
[`alacritty_terminal`](https://github.com/alacritty/alacritty), for Windows, macOS and Linux.

![Six Claude Code sessions at work in Manifold](assets/screenshot.jpg)

## Key features

- **Agents side by side.** Every pane is a real terminal. Claude Code, Codex and OpenCode run in
  it as they are, each Claude Code pane under the account you pick for it.
- **Status at a glance.** Each agent's state (working, waiting for you, done) shows on its pane,
  in the sidebar and in the title bar, with its context fill and usage.
- **Workspaces and worktrees.** Save a folder with its layout of panes, give each agent a git
  worktree of its own and compare what they did.
- **SSH and SFTP.** Profiles with stored passwords, keep-alive and reconnect, a file browser, and
  port forwards you switch on with one click.
- **Tools for the agents.** An agent can open a pane, a file or a page, run a command on one of
  your SSH servers or hand work to another agent; Manifold asks you first.
- **MCP servers** for every agent started in Manifold, **skills and plugins** for Claude Code.
- **Settings Sync** through an optional account, end-to-end encrypted.
- **Signed updates.**

## Download

The [releases](https://github.com/LukasRahn/manifold-releases/releases) hold the Windows installer
and the macOS dmg (Apple Silicon and Intel). The app updates itself. On Linux, build it from
source for now ([Linux packaging](ci/linux/README.md)).

## Build from source

```sh
node scripts/conpty.mjs target/debug target/release        # Windows: Microsoft's pseudoconsole, once
cargo build --release -p manifold_askpass -p manifold_holder   # the helpers, once
cargo run --release -p manifold     # Windows, Linux
cargo run --release -p manifold --features gpui_platform/runtime_shaders,gpui_platform/font-kit   # macOS without Xcode
```

The app looks for its helpers next to its own executable: `manifold-askpass` (stored SSH
passwords) and `manifold-holder` (terminals that outlive the app). Tests, the UI gallery, the
data folder and measuring: [docs/development.md](docs/development.md).

<details>
<summary>Keys</summary>

| Key | Action |
|---|---|
| Ctrl+T / Ctrl+W | New tab / close tab |
| Ctrl+PgDn / Ctrl+PgUp | Next / previous tab |
| Alt+S / Alt+E | Split right / down |
| Alt+W twice | Close pane |
| Ctrl+B | Show / hide the sidebar |
| Alt+arrows | Move focus |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous pane |
| Alt+Enter | Maximize / restore pane |
| Alt+G | Even out all panes |
| Alt+Shift+arrows | Swap pane with its neighbour |
| select | Copy |
| Ctrl+Shift+C / Ctrl+Shift+V, right-click | Copy / paste |
| drag a gap between panes or beside the sidebar | Resize |
| drag a tab in the sidebar | Reorder tabs |
| wheel | Scrollback (10 000 lines) |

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
of this repository.
