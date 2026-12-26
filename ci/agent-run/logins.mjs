// Two made-up logins of Claude Code for ci/agent-run/run.sh's switch at a limit: its own in <home>,
// token 1, and the one in the folder <account>, token 2. The fake model tells them apart by that, no
// other server ever sees them, and both know <work> as a folder they may work in.
//
//   node ci/agent-run/logins.mjs <home> <work> <account>
import fs from 'node:fs'
import path from 'node:path'

const [home, work, account] = process.argv.slice(2)
const put = (file, data) => {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, JSON.stringify(data), { mode: 0o600 })
}
const login = (folder, config, n) => {
  put(path.join(folder, '.credentials.json'), {
    claudeAiOauth: {
      accessToken: `not-a-token-${n}`, refreshToken: `not-a-refresh-token-${n}`, expiresAt: Date.now() + 8 * 3600e3,
      scopes: ['user:inference', 'user:profile', 'user:sessions:claude_code'], subscriptionType: 'max', rateLimitTier: 'default_claude_max_5x',
    },
  })
  put(config, {
    hasCompletedOnboarding: true, theme: 'dark', lastOnboardingVersion: '9.9.9', hasSeenAutoDefaultNudge: true,
    oauthAccount: {
      accountUuid: `00000000-0000-4000-8000-00000000000${n}`, emailAddress: `runner-${n}@example.test`,
      organizationUuid: `00000000-0000-4000-8000-00000000010${n}`, organizationRateLimitTier: 'default_claude_max_5x',
      organizationType: 'claude_max', organizationRole: 'admin', hasExtraUsageEnabled: false, billingType: 'stripe_subscription',
    },
    projects: { [work]: { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true } },
  })
}
login(path.join(home, '.claude'), path.join(home, '.claude.json'), 1)
login(account, path.join(account, '.claude.json'), 2)
