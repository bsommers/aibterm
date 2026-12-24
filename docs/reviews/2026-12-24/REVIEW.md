# Repository review and improvement plan, 2026-12-24

**Recommendation** — Keep the milestone PR in draft until Linux CI passes and the mailbox recovery guarantees below are agreed. Review the hook isolation and mailbox changes separately.

This review covered the local milestone series through `d6ccb7e`, the PTY launch path, the daemon mailbox, MCP argument conversion, verification scripts and GitHub workflows. The external hook review assumes the locally installed Herdr v8 Codex SessionStart integration. No active Git hook, tracked hook implementation or repository webhook was found. No external hook configuration was changed.

## Hook behavior

With a disposable Unix socket and synthetic inputs, a matching event sent one `pane.report_agent_session` request containing pane, agent, source, sequence and session ID. The transcript path was required but did not appear in the payload. A different event, a mismatched inherited thread and a missing transcript were ignored.

- **Fixed in the PTY branch.** The daemon inherited all four routing and identity variables from its launcher. This could send nested session reports to a parent pane or suppress reports for a new thread. The new daemon test failed with four markers present before the fix and passed afterward with configuration preserved.
- **External follow-up.** A JSON array raised an AttributeError at the first dictionary lookup. An absent event name still allowed a report. In the upstream integration, require an object and an explicit SessionStart event, and bound input before writing a temporary file. Test arrays, null, missing event names, oversize input and disconnected sockets. The installer overwrites local script edits.

## Work in priority order

| Priority | Evidence and action | Acceptance test |
|---|---|---|
| P0 | Mailbox disk operations in `mailbox.rs` used to unlink the original even when dead-letter persistence failed. This series retains the file. Follow up by surfacing failed writes and deletes to callers, and ordering disk operations per message across concurrent handlers in `state.rs`. | Inject failures on lease, ack and nack. Race requeue with receive, restart and verify that acknowledged IDs stay absent and every pending ID has one recoverable record. |
| P0 | TTL and lease conversions could wrap or panic. This series checks duration conversion, timestamp addition and RFC 3339 range before changing the queue. | Run the invalid-duration and failed-dead-letter restart tests. Extend to CLI and MCP wire errors and verify the next call succeeds. |
| P1 | MCP `main.rs` narrows rows, columns and delivery limits with casts. Replace these with checked conversions and align schema maxima. | Test zero, maximum, maximum plus one, negative and fractional values. Invalid requests must fail before contacting the daemon. |
| P1 | The initial Linux job failed during action resolution. The workflow repair pins the verified cache revision, provisions pytest and Zig 0.17 for Linux and gives checkout-free release jobs a repository. CI also includes PRs targeting `review/**`. | Confirm Linux results on stacked PRs, use macOS for PTY changes and validate packaging in a dry run without publishing. |
| P1 | `scripts/verify.sh` merges previous stage results into the current verdict. An earlier integration failure can stop a quick run before CI retries integration. The match filter also follows Cargo's argument separator before a Cargo-only flag. | Test failed integration → quick → integration and filtered runs in a temporary output directory. Report current status separately from history and pass filters as arguments. |
| P2 | Root and .github community guides overlap. The root guide now lists pytest and the Linux Zig prerequisite. | Consolidate the guides and run onboarding on a clean checkout. |

## Suggested functionality

1. Add read-only mailbox health to `aibterm health --json` and MCP. Include queue depth, oldest pending age, leases, dead letters and persistence failures. Exclude message bodies and lease tokens.
2. Add dead-letter replay by ID with a preview, a fresh ID linked to its source and duplicate replay protection. Require a successful write before archiving the original.
3. Add a session diagnostics command that reports which session markers were removed by name only. Test that it never prints values or transcript paths.

## Test evidence

On macOS the combined branch passed 91 Rust unit tests, 3 smoke tests, 26 daemon integration tests and 4 Python documentation tests. Local CI also checked formatting, Clippy and release binaries. Counts describe executed tests. No line coverage was measured. The local run did not exercise release publishing, Windows, or interactive GUI rendering.
