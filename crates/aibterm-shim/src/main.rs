//! `aibterm-shim` binary entrypoint.
//!
//! Reads a single `ShimConfig` JSON document from stdin (bounded to
//! [`MAX_CONFIG_BYTES`]). Refuses unexpected CLI arguments so secrets such as
//! `nonce` are never exposed in process `argv`.

use aibterm_shim::{server, ShimConfig, MAX_CONFIG_BYTES};
use std::io::{self, Read, Write};
use std::process::ExitCode;

fn print_error_json(msg: &str) {
    let payload = serde_json::json!({ "ok": false, "error": msg });
    let _ = writeln!(io::stdout(), "{payload}");
    let _ = io::stdout().flush();
    let _ = writeln!(io::stderr(), "aibterm-shim: {msg}");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag] = args.as_slice() {
        if flag == "--help" || flag == "-h" {
            println!(
                "aibterm-shim — reads ShimConfig JSON from stdin; takes no positional arguments."
            );
            return ExitCode::SUCCESS;
        }
        if flag == "--version" || flag == "-V" {
            println!("aibterm-shim {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
    }
    if !args.is_empty() {
        print_error_json("unexpected CLI arguments (pass ShimConfig JSON over stdin, never argv)");
        return ExitCode::from(2);
    }

    let mut raw = Vec::new();
    let limit = (MAX_CONFIG_BYTES + 1) as u64;
    if let Err(e) = io::stdin().take(limit).read_to_end(&mut raw) {
        print_error_json(&format!("failed to read config from stdin: {e}"));
        return ExitCode::FAILURE;
    }
    if raw.len() > MAX_CONFIG_BYTES {
        print_error_json(&format!(
            "config exceeds maximum size of {MAX_CONFIG_BYTES} bytes"
        ));
        return ExitCode::FAILURE;
    }

    let cfg: ShimConfig = match serde_json::from_slice(&raw) {
        Ok(c) => c,
        Err(e) => {
            print_error_json(&format!("invalid ShimConfig JSON: {e}"));
            return ExitCode::FAILURE;
        }
    };

    // Daemonize via fork()+setsid() while still single-threaded so the shim is
    // adopted by PID 1 and never leaves a zombie process in `aibtermd` or tests.
    // The grandchild inherits stdout to emit the readiness JSON line, then
    // redirects stdio to /dev/null.
    #[cfg(unix)]
    {
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            print_error_json(&format!("fork failed: {}", io::Error::last_os_error()));
            return ExitCode::FAILURE;
        }
        if pid > 0 {
            unsafe { libc::_exit(0) };
        }
        let _ = unsafe { libc::setsid() };
    }

    if let Err(e) = server::run_server(&cfg, true) {
        print_error_json(&e.to_string());
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
