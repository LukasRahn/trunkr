# Contributing

Thanks for your interest. Trunkr is maintained by one person, so the rules are short:

- **Bugs and ideas:** open an issue here, with its form. Bug reports are always welcome.
- **Questions:** ask on [Discord](https://discord.gg/cM8n5sAYU3).
- **Security issues:** never in a public issue; see [SECURITY.md](SECURITY.md).
- **Pull requests only for an issue the maintainer agreed to.** Ask in the issue first. A pull
  request nobody asked for is closed, however good it is: every change has to fit the app's design
  and be maintained afterwards.
- A pull request keeps to its issue, adds a test for what it changes, and passes
  `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace`.
- Everything in English: code, comments, UI text, commits.

The work on Trunkr happens in a private copy of this repository and is published here, so a pull
request is never merged here as it is. An agreed one is taken over by hand, with you as co-author,
and closed once the change is here.

By submitting a contribution you license it under this repository's license,
[AGPL-3.0-only](LICENSE).
