# Security Policy

## Supported versions

| Version | Supported |
|---------|-----------|
| `0.1.x` / `main` | Yes |

## Reporting a vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

Report vulnerabilities privately using GitHub Security Advisories:

- <https://github.com/bsommers/aibterm/security/advisories/new>

Include, when possible:

- Affected component (`aibtermd`, `aibterm-client`, `aibterm-cli`, `aibterm-tui`, `aibterm-gui`, `aibterm-mcp`, or IPC/protocol).
- Reproduction steps or a minimal proof of concept.
- Impact assessment (e.g., auth bypass, path traversal, env/secret leak, DoS).

We will acknowledge reports promptly and coordinate a fix before public disclosure.

## Security model notes

- `aibtermd` stores runtime state under `~/.aibterm` (`0o700` dirs, `0o600` files via atomic writes).
- Unix socket connections are protected by directory permissions; optional TCP mode (`--listen`) requires a bearer token (`~/.aibterm/auth.token`, compared in constant time) and is intended to be tunnelled over SSH (`aibterm remote ssh`).
- Request line lengths, batch sizes, and concurrent connections are capped (`Busy` load shedding).
- Layout and checkpoint names are validated against traversal characters (`[A-Za-z0-9_-]{1,64}`).
- Checkpoints persist only an allowlist of environment variables to avoid storing secrets.
