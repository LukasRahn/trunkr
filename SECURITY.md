# Security

Please report a vulnerability privately through GitHub:
[**Security → Report a vulnerability**](https://github.com/LukasRahn/trunkr/security/advisories/new)
on this repository. Don't open a public issue for it.

Say what an attacker can do, on which version and platform, and how to reproduce it. You'll get an
answer within a week. A fix comes with the next release; older versions get none.

In scope: the app and its helpers in this repository (`trunkr`, `trunkr-askpass`,
`trunkr-holder`), the update check (`crates/update`), the stored secrets (`crates/secrets`), the
Settings Sync vault (`crates/sync`) and the agent tools. The account server is not in this
repository, but reports about how the app talks to it are welcome here too.
