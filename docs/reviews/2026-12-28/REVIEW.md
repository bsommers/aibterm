# December 28 integration review

[Previous assessment](../2026-12-24/REVIEW.md) · [Operating the daemon](../../operations.md) · [Testing](../../TESTING.md)

## What changed

Baseline `01575af` on GitHub includes PRs #1–13 and #15–18. The main checkout had been 61 commits behind. A range comparison of the separate follow-up commit `cf349bc` against `c675068` shows surrounding test context differences. Its patch is already represented on main. Keep that worktree available to its owner. The commit log alone does not establish which editing session produced each change.

| Area | Assessment | Evidence and next check |
|---|---|---|
| Session recovery | Improved | PRs #5, #7, #9 and #13 cover journal recovery, unresponsive sessions, supervised restarts and process cleanup. Exercise both direct and shim backends during upgrades. |
| Mailbox | Improved | PR #10 covers vanished receivers. Health, dead-letter replay and environment diagnostics proposed on December 24 now exist. Test application-level deduplication when a worker exits between processing and acknowledgment. |
| MCP and launch validation | Improved | PRs #8, #11, #15, #17 and #18 cover argument checks, token isolation, bounded program probes and swarm preflight. Keep schema and command tests together. |
| CI and packaging | Check before merging | PR #16 added the required CI gate. The PR #14 resolution preserves that gate, fixes invalid Pages YAML and includes the sixth binary in release archives. A real release was not published. |
| Desktop | Local build tested | The app includes the GUI, daemon and shim. Startup and reconnect were exercised against an isolated data directory. Distribution signing, notarization and a cross-version upgrade with live jobs remain untested. |

## Next priorities

1. Verify the release and Pages workflows on GitHub after review. Keep write access confined to publishing jobs. Check archive checksums and all six binary names before tagging a production release.
2. Test upgrades with a disposable workspace that contains active shells, an in-flight mailbox lease, saved layouts and a manual checkpoint. Record which processes survive for each backend. Never use a user's active daemon for a crash test.
3. Add a read-only checkpoint browser with session, label and time filters. Show the working directory and recorded Git reference before an explicit restore. A restore creates a new session.
4. Add scrollback search with per-pane match navigation and bounded memory. Test wide characters, line wrapping and changing output. Evaluate the agent dashboard after checking which status fields operators actually need.

## Verification limits

The macOS gate runs seven quick stages, five integration suites and the release build. It differs from Linux CI, which includes additional integration, system and security tests. The isolated GUI smoke test checks launch, daemon attachment and shell identity. It does not test keyboard shortcuts, pointer interactions or visual rendering. The external Herdr integration and any uncommitted work on other machines were outside this checkout.
