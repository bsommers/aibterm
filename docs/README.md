# aibterm documentation

[← Back to Project README](../README.md) · [GitHub Pages showcase](index.html)

## Start by task

- [Install and try a terminal](usermanual/01-getting-started.md) or [find the installed binaries](running.md#build-and-install).
- [Recover sessions and inspect state](operations.md) or [troubleshoot an error](usermanual/07-troubleshooting-and-faq.md).
- [Connect an agent or build a client](interfaces.md).
- [Find a crate, trace input or generate API docs](repository.md).

## Reading order

1. [Purpose & threat model](purpose.md) — why aibterm exists
2. [Architecture](architecture.md) — daemon, VT, clients, IPC
3. [Running & configuration](running.md) — install, env, CLI reference
4. [How-to recipes](how-to.md) — copy-paste operational workflows
5. [User manual](usermanual/README.md) — chapter guide
6. [TESTING](TESTING.md) · [EVIDENCE](EVIDENCE.md) · [ADR 001](adr/001-daemon-ipc-vt.md) · [ADR 002](adr/002-pty-shim-ownership.md)
7. [December 28 integration review and next priorities](reviews/2026-12-28/REVIEW.md)
8. [Repository review and improvement plan](reviews/2026-12-24/REVIEW.md) (2026-12-24)

## Visual showcase

| Graphic | Description |
|---------|-------------|
| ![architecture](assets/examples/architecture-overview.svg) | Clients → `aibtermd` → PTY / VT / harness |
| ![session workflow](assets/examples/workflow-session-roundtrip.svg) | Create → write → screen → checkpoint |
| ![SSH workflow](assets/examples/workflow-ssh-remote.svg) | Remote TCP + local tunnel |
| ![capabilities](assets/examples/capability-matrix.svg) | Phase 1 capability gates |

## Regenerate graphics

```bash
python3 scripts/render-graphics.py
```
