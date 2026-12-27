//! Per-PTY Unix socket server (`poll`-based, zero tokio runtime).

use crate::{ShimConfig, ShimError, MAX_UNIX_SOCK_LEN};
use std::path::Path;

/// Validates that a Unix domain socket path fits safely under `SUN_LEN`.
pub fn validate_sock_path(path: &Path) -> Result<(), ShimError> {
    #[cfg(unix)]
    let len = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().len()
    };
    #[cfg(not(unix))]
    let len = path.as_os_str().len();

    if len > MAX_UNIX_SOCK_LEN {
        return Err(ShimError::SocketPathTooLong {
            len,
            max: MAX_UNIX_SOCK_LEN,
            path: path.display().to_string(),
        });
    }
    Ok(())
}

/// Verifies that the peer UID matches the expected UID.
pub fn verify_peer_uid(expected_uid: u32, actual_uid: u32) -> Result<(), ShimError> {
    if expected_uid != actual_uid {
        return Err(ShimError::Unauthorized(format!(
            "peer uid mismatch (expected {expected_uid}, got {actual_uid})"
        )));
    }
    Ok(())
}

#[cfg(unix)]
mod unix_impl {
    use super::*;
    use crate::protocol::{
        decode_client_payload, encode_shim_msg, try_extract_frame, ClientMsg, ShimMsg,
    };
    use crate::ring::RingBuffer;
    use crate::{constant_time_eq, MAX_FRAME_BYTES, MAX_OUTPUT_CHUNK_BYTES};
    use std::collections::VecDeque;
    use std::ffi::{CString, OsStr};
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const MAX_PENDING_CLIENTS: usize = 16;
    const PENDING_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
    const POLL_TIMEOUT_MS: i32 = 50;
    const MAX_INBOUND_BUF: usize = MAX_FRAME_BYTES + 16;

    static UMASK_LOCK: Mutex<()> = Mutex::new(());

    #[derive(serde::Serialize)]
    struct ReadinessOk<'a> {
        ok: bool,
        shim_pid: u32,
        child_pid: u32,
        sock_path: &'a Path,
    }

    struct PendingClient {
        stream: UnixStream,
        in_buf: Vec<u8>,
        accepted_at: Instant,
    }

    struct Controller {
        stream: UnixStream,
        in_buf: Vec<u8>,
        out_buf: VecDeque<u8>,
        out_cap: usize,
    }

    impl Controller {
        fn enqueue(&mut self, bytes: &[u8]) -> bool {
            if self.out_buf.len().saturating_add(bytes.len()) > self.out_cap {
                return false;
            }
            self.out_buf.extend(bytes);
            true
        }

        fn enqueue_msg(&mut self, msg: &ShimMsg) -> bool {
            match encode_shim_msg(msg) {
                Ok(frame) => self.enqueue(&frame),
                Err(_) => false,
            }
        }

        fn flush_out(&mut self) -> io::Result<()> {
            while !self.out_buf.is_empty() {
                let (first, second) = self.out_buf.as_slices();
                let chunk = if !first.is_empty() { first } else { second };
                match write_fd(self.stream.as_raw_fd(), chunk) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "controller write returned 0",
                        ))
                    }
                    Ok(n) => {
                        self.out_buf.drain(..n);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
    }

    fn ensure_private_dir(path: &Path) -> Result<(), ShimError> {
        std::fs::create_dir_all(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    fn acquire_flock(lock_path: &Path) -> Result<File, ShimError> {
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir(parent)?;
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)?;
        set_cloexec(file.as_raw_fd())?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                return Err(ShimError::AlreadyRunning(lock_path.display().to_string()));
            }
            return Err(err.into());
        }
        Ok(file)
    }

    fn bind_private_unix_listener(sock_path: &Path) -> Result<UnixListener, ShimError> {
        validate_sock_path(sock_path)?;
        if let Some(parent) = sock_path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir(parent)?;
            }
        }
        let _guard = UMASK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_umask = unsafe { libc::umask(0o177) };
        let bind_res = UnixListener::bind(sock_path);
        unsafe { libc::umask(prev_umask) };
        drop(_guard);

        let listener = bind_res?;
        let mode = std::fs::metadata(sock_path)?.permissions().mode() & 0o777;
        if mode != 0o600 {
            std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o600))?;
        }
        set_cloexec(listener.as_raw_fd())?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    }

    fn set_cloexec(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn set_nonblocking(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn read_fd(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
    }

    fn write_fd(fd: RawFd, buf: &[u8]) -> io::Result<usize> {
        loop {
            let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
    }

    /// Queries the peer's effective UID over a connected Unix domain socket.
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly"
    ))]
    pub fn peer_uid(fd: RawFd) -> Result<u32, ShimError> {
        let mut cred: libc::xucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::xucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERCRED,
                (&mut cred as *mut libc::xucred).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(cred.cr_uid)
    }

    /// Queries the peer's effective UID over a connected Unix domain socket.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn peer_uid(fd: RawFd) -> Result<u32, ShimError> {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(cred.uid)
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android"
    )))]
    pub fn peer_uid(_fd: RawFd) -> Result<u32, ShimError> {
        Err(ShimError::Unsupported(
            "peer credential check not implemented for this Unix target".into(),
        ))
    }

    fn resolve_program(program: &str) -> Result<CString, ShimError> {
        if program.contains('/') {
            return CString::new(program)
                .map_err(|_| ShimError::Pty("program contains NUL byte".into()));
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let candidate = dir.join(program);
                if let Ok(meta) = std::fs::metadata(&candidate) {
                    if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                        return CString::new(candidate.as_os_str().as_bytes())
                            .map_err(|_| ShimError::Pty("resolved path contains NUL byte".into()));
                    }
                }
            }
        }
        Err(ShimError::Pty(format!(
            "executable not found in PATH: {program}"
        )))
    }

    fn build_envp(
        overrides: &[(String, String)],
        strip_env: &[String],
    ) -> Result<Vec<CString>, ShimError> {
        let mut vars: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| !strip_env.iter().any(|s| s == k))
            .collect();
        let set_var = |vars: &mut Vec<(String, String)>, k: &str, v: &str| {
            if let Some(existing) = vars.iter_mut().find(|(ek, _)| ek == k) {
                existing.1 = v.to_string();
            } else {
                vars.push((k.to_string(), v.to_string()));
            }
        };
        let has_key = |vars: &[(String, String)], k: &str| vars.iter().any(|(ek, _)| ek == k);

        if !has_key(&vars, "TERM") {
            set_var(&mut vars, "TERM", "xterm-256color");
        }
        if !has_key(&vars, "COLORTERM") {
            set_var(&mut vars, "COLORTERM", "truecolor");
        }
        set_var(&mut vars, "TERM_PROGRAM", "aibterm");
        if !has_key(&vars, "LANG") && !has_key(&vars, "LC_ALL") {
            set_var(&mut vars, "LANG", "en_US.UTF-8");
        }
        for (k, v) in overrides {
            set_var(&mut vars, k, v);
        }

        let mut envp = Vec::with_capacity(vars.len());
        for (k, v) in vars {
            let entry = format!("{k}={v}");
            envp.push(
                CString::new(entry)
                    .map_err(|_| ShimError::Pty("env entry contains NUL byte".into()))?,
            );
        }
        Ok(envp)
    }

    fn spawn_pty(cfg: &ShimConfig) -> Result<(OwnedFd, u32), ShimError> {
        let mut master_fd: RawFd = -1;
        let mut slave_fd: RawFd = -1;
        let mut ws = libc::winsize {
            ws_row: cfg.rows.max(1),
            ws_col: cfg.cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                // A raw pointer: `winp` is `*const` on Linux and `*mut` on macOS.
                std::ptr::addr_of_mut!(ws),
            )
        };
        if rc != 0 {
            return Err(ShimError::Pty(format!(
                "openpty failed: {}",
                io::Error::last_os_error()
            )));
        }
        let master = unsafe { OwnedFd::from_raw_fd(master_fd) };
        let slave = unsafe { OwnedFd::from_raw_fd(slave_fd) };
        set_cloexec(master.as_raw_fd())?;
        set_cloexec(slave.as_raw_fd())?;

        // Prepare all CStrings before fork() so the child does zero allocations.
        let prog_c = resolve_program(&cfg.program)?;
        let mut argv_c = Vec::with_capacity(1 + cfg.args.len());
        argv_c.push(
            CString::new(cfg.program.as_str())
                .map_err(|_| ShimError::Pty("argv[0] contains NUL byte".into()))?,
        );
        for a in &cfg.args {
            argv_c.push(
                CString::new(a.as_str())
                    .map_err(|_| ShimError::Pty("arg contains NUL byte".into()))?,
            );
        }
        let mut argv_ptrs: Vec<*const libc::c_char> = argv_c.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        let envp_c = build_envp(&cfg.env, &cfg.strip_env)?;
        let mut envp_ptrs: Vec<*const libc::c_char> = envp_c.iter().map(|s| s.as_ptr()).collect();
        envp_ptrs.push(std::ptr::null());

        let cwd_c = if cfg.cwd.as_os_str().is_empty() {
            None
        } else {
            Some(
                CString::new(OsStr::as_bytes(cfg.cwd.as_os_str()))
                    .map_err(|_| ShimError::Pty("cwd contains NUL byte".into()))?,
            )
        };

        // Pipe to report execve errno back to parent cleanly.
        let mut err_pipe = [0 as RawFd; 2];
        if unsafe { libc::pipe(err_pipe.as_mut_ptr()) } != 0 {
            return Err(ShimError::Pty(format!(
                "pipe failed: {}",
                io::Error::last_os_error()
            )));
        }
        let err_read = unsafe { OwnedFd::from_raw_fd(err_pipe[0]) };
        let err_write = unsafe { OwnedFd::from_raw_fd(err_pipe[1]) };
        set_cloexec(err_read.as_raw_fd())?;
        set_cloexec(err_write.as_raw_fd())?;

        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(ShimError::Pty(format!(
                "fork failed: {}",
                io::Error::last_os_error()
            )));
        }
        if pid == 0 {
            // Child process — async-signal-safe calls only.
            unsafe {
                libc::close(master.as_raw_fd());
                libc::close(err_read.as_raw_fd());
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::setsid();
                libc::ioctl(slave.as_raw_fd(), libc::TIOCSCTTY as _, 0);

                let sfd = slave.as_raw_fd();
                if sfd != 0 {
                    libc::dup2(sfd, 0);
                }
                if sfd != 1 {
                    libc::dup2(sfd, 1);
                }
                if sfd != 2 {
                    libc::dup2(sfd, 2);
                }
                if sfd > 2 {
                    libc::close(sfd);
                }
                if let Some(ref cwd) = cwd_c {
                    if libc::chdir(cwd.as_ptr()) != 0 {
                        let e = io::Error::last_os_error().raw_os_error().unwrap_or(1);
                        let bytes = e.to_ne_bytes();
                        let _ =
                            libc::write(err_write.as_raw_fd(), bytes.as_ptr().cast(), bytes.len());
                        libc::_exit(127);
                    }
                }
                libc::execve(prog_c.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr());
                let e = io::Error::last_os_error().raw_os_error().unwrap_or(1);
                let bytes = e.to_ne_bytes();
                let _ = libc::write(err_write.as_raw_fd(), bytes.as_ptr().cast(), bytes.len());
                libc::_exit(127);
            }
        }

        // Parent process.
        drop(slave);
        drop(err_write);

        // Wait for execve to succeed (EOF) or report errno.
        let mut errno_bytes = [0u8; 4];
        let mut filled = 0;
        while filled < 4 {
            match read_fd(err_read.as_raw_fd(), &mut errno_bytes[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(_) => break,
            }
        }
        drop(err_read);
        if filled == 4 {
            let code = i32::from_ne_bytes(errno_bytes);
            let mut status: libc::c_int = 0;
            unsafe {
                libc::waitpid(pid, &mut status, 0);
            }
            return Err(ShimError::Pty(format!(
                "exec failed for {}: {}",
                cfg.program,
                io::Error::from_raw_os_error(code)
            )));
        }

        set_nonblocking(master.as_raw_fd())?;
        Ok((master, pid as u32))
    }

    fn set_winsize(master_fd: RawFd, cols: u16, rows: u16) {
        let ws = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            libc::ioctl(master_fd, libc::TIOCSWINSZ as _, &ws);
        }
    }

    fn signal_process_group(child_pid: u32, sig: i32) {
        if child_pid > 0 && child_pid <= i32::MAX as u32 {
            unsafe {
                libc::kill(-(child_pid as i32), sig);
            }
        }
    }

    fn decode_wait_status(status: libc::c_int) -> Option<i32> {
        if libc::WIFEXITED(status) {
            Some(libc::WEXITSTATUS(status))
        } else if libc::WIFSIGNALED(status) {
            Some(128 + libc::WTERMSIG(status))
        } else {
            None
        }
    }

    fn try_reap_child(child_pid: u32) -> Option<Option<i32>> {
        let mut status: libc::c_int = 0;
        loop {
            let rc = unsafe { libc::waitpid(child_pid as libc::pid_t, &mut status, libc::WNOHANG) };
            if rc == 0 {
                return None;
            }
            if rc > 0 {
                return Some(decode_wait_status(status));
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Some(None);
        }
    }

    fn terminate_child(child_pid: u32, alive: &mut bool, exit_code: &mut Option<i32>) {
        if !*alive {
            return;
        }
        signal_process_group(child_pid, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            if let Some(code) = try_reap_child(child_pid) {
                *alive = false;
                *exit_code = code;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        signal_process_group(child_pid, libc::SIGKILL);
        let kill_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < kill_deadline {
            if let Some(code) = try_reap_child(child_pid) {
                *alive = false;
                *exit_code = code;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        *alive = false;
    }

    fn redirect_stdio_to_devnull() {
        let devnull = CString::new("/dev/null").unwrap();
        let fd = unsafe { libc::open(devnull.as_ptr(), libc::O_RDWR) };
        if fd >= 0 {
            unsafe {
                if fd != 0 {
                    libc::dup2(fd, 0);
                }
                if fd != 1 {
                    libc::dup2(fd, 1);
                }
                if fd != 2 {
                    libc::dup2(fd, 2);
                }
                if fd > 2 {
                    libc::close(fd);
                }
            }
        }
    }

    fn send_error_and_close(stream: &UnixStream, msg: &str) {
        if let Ok(frame) = encode_shim_msg(&ShimMsg::Error(msg.to_string())) {
            let _ = write_fd(stream.as_raw_fd(), &frame);
        }
    }

    fn cleanup_files(sock_path: &Path, lock_path: &Path) {
        let _ = std::fs::remove_file(sock_path);
        let _ = std::fs::remove_file(lock_path);
    }

    pub fn run_server(cfg: &ShimConfig, report_ready: bool) -> Result<(), ShimError> {
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        validate_sock_path(&cfg.sock_path)?;

        // 1. Acquire exclusive flock before touching sock_path.
        let _lock_file = acquire_flock(&cfg.lock_path)?;

        // 2. Unlink any stale socket now that we hold the exclusive lock.
        match std::fs::remove_file(&cfg.sock_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }

        // 3. Bind private 0o600 Unix socket.
        let listener = bind_private_unix_listener(&cfg.sock_path)?;

        // 4. Spawn PTY child in its own session.
        let (pty_master, child_pid) = match spawn_pty(cfg) {
            Ok(pair) => pair,
            Err(e) => {
                cleanup_files(&cfg.sock_path, &cfg.lock_path);
                return Err(e);
            }
        };

        // 5. Report readiness immediately before entering the drain loop.
        if report_ready {
            let ready = ReadinessOk {
                ok: true,
                shim_pid: std::process::id(),
                child_pid,
                sock_path: &cfg.sock_path,
            };
            let line = format!("{}\n", serde_json::to_string(&ready)?);
            let mut stdout = io::stdout();
            let _ = stdout.write_all(line.as_bytes());
            let _ = stdout.flush();
            redirect_stdio_to_devnull();
        }

        let expected_uid = unsafe { libc::geteuid() };
        let mut cols = cfg.cols.max(1);
        let mut rows = cfg.rows.max(1);
        let mut ring = RingBuffer::new(cfg.ring_bytes);
        let out_cap = cfg
            .ring_bytes
            .saturating_mul(2)
            .max(MAX_FRAME_BYTES)
            .saturating_add(64 * 1024);

        let mut pty_in_buf: VecDeque<u8> = VecDeque::new();
        let mut pty_eof = false;
        let mut alive = true;
        let mut exit_code: Option<i32> = None;
        let mut exited_at: Option<Instant> = None;

        let mut ever_attached = false;
        let startup_deadline =
            Instant::now() + Duration::from_millis(cfg.startup_timeout_ms.max(100));
        let post_exit_grace = Duration::from_millis(cfg.post_exit_grace_ms);

        let mut pending: Vec<PendingClient> = Vec::new();
        let mut controller: Option<Controller> = None;
        let mut read_buf = vec![0u8; 32 * 1024];

        let mut explicit_kill = false;

        loop {
            let now = Instant::now();

            // Check startup attach timeout.
            if !ever_attached && now >= startup_deadline {
                terminate_child(child_pid, &mut alive, &mut exit_code);
                break;
            }

            // Reap child if exited.
            if alive {
                if let Some(code) = try_reap_child(child_pid) {
                    alive = false;
                    exit_code = code;
                    exited_at = Some(now);
                    if let Some(ref mut ctrl) = controller {
                        if !ctrl.enqueue_msg(&ShimMsg::Exited { code }) {
                            controller = None;
                        }
                    }
                }
            }

            // Expire post-exit grace if no controller is attached.
            if !alive && controller.is_none() {
                if let Some(at) = exited_at {
                    if now.duration_since(at) >= post_exit_grace {
                        break;
                    }
                }
            }

            // Expire slow pending handshakes.
            pending.retain(|p| now.duration_since(p.accepted_at) < PENDING_HANDSHAKE_TIMEOUT);

            // Build pollfd vector.
            let mut pfds: Vec<libc::pollfd> = Vec::with_capacity(2 + pending.len() + 1);
            let listener_idx = pfds.len();
            pfds.push(libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });

            let pty_idx = if !pty_eof || !pty_in_buf.is_empty() {
                let mut events = 0i16;
                if !pty_eof {
                    events |= libc::POLLIN;
                }
                if !pty_in_buf.is_empty() {
                    events |= libc::POLLOUT;
                }
                let idx = pfds.len();
                pfds.push(libc::pollfd {
                    fd: pty_master.as_raw_fd(),
                    events,
                    revents: 0,
                });
                Some(idx)
            } else {
                None
            };

            let ctrl_idx = controller.as_ref().map(|ctrl| {
                let mut events = libc::POLLIN;
                if !ctrl.out_buf.is_empty() {
                    events |= libc::POLLOUT;
                }
                let idx = pfds.len();
                pfds.push(libc::pollfd {
                    fd: ctrl.stream.as_raw_fd(),
                    events,
                    revents: 0,
                });
                idx
            });

            let pending_start = pfds.len();
            for p in &pending {
                pfds.push(libc::pollfd {
                    fd: p.stream.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }

            let rc = unsafe {
                libc::poll(
                    pfds.as_mut_ptr(),
                    pfds.len() as libc::nfds_t,
                    POLL_TIMEOUT_MS,
                )
            };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }

            // 1. Accept new connections into pending list.
            if pfds[listener_idx].revents & libc::POLLIN != 0 {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if pending.len() >= MAX_PENDING_CLIENTS {
                                drop(stream);
                                continue;
                            }
                            if set_cloexec(stream.as_raw_fd()).is_err()
                                || stream.set_nonblocking(true).is_err()
                            {
                                drop(stream);
                                continue;
                            }
                            pending.push(PendingClient {
                                stream,
                                in_buf: Vec::new(),
                                accepted_at: Instant::now(),
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                }
            }

            // 2. Drain PTY master (ALWAYS, even with no controller attached).
            if let Some(idx) = pty_idx {
                let rev = pfds[idx].revents;
                if rev & libc::POLLIN != 0 || rev & (libc::POLLHUP | libc::POLLERR) != 0 {
                    loop {
                        match read_fd(pty_master.as_raw_fd(), &mut read_buf) {
                            Ok(0) => {
                                pty_eof = true;
                                break;
                            }
                            Ok(n) => {
                                let data = &read_buf[..n];
                                ring.push(data);
                                if let Some(ref mut ctrl) = controller {
                                    let msg = ShimMsg::Output {
                                        seq: ring.next_seq(),
                                        data: data.to_vec(),
                                    };
                                    if !ctrl.enqueue_msg(&msg) {
                                        controller = None;
                                    }
                                }
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                            Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                                pty_eof = true;
                                break;
                            }
                            Err(_) => {
                                pty_eof = true;
                                break;
                            }
                        }
                    }
                }
                if rev & libc::POLLOUT != 0 && !pty_in_buf.is_empty() {
                    while !pty_in_buf.is_empty() {
                        let (first, second) = pty_in_buf.as_slices();
                        let chunk = if !first.is_empty() { first } else { second };
                        match write_fd(pty_master.as_raw_fd(), chunk) {
                            Ok(0) => {
                                pty_in_buf.clear();
                                break;
                            }
                            Ok(n) => {
                                pty_in_buf.drain(..n);
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                pty_in_buf.clear();
                                break;
                            }
                        }
                    }
                }
            }

            // 3. Service active controller (read commands, flush outbound).
            let mut drop_controller = false;
            let mut protocol_abort = false;
            if let Some(idx) = ctrl_idx {
                let rev = pfds[idx].revents;
                if let Some(ref mut ctrl) = controller {
                    if rev & libc::POLLIN != 0 {
                        loop {
                            match read_fd(ctrl.stream.as_raw_fd(), &mut read_buf) {
                                Ok(0) => {
                                    drop_controller = true;
                                    break;
                                }
                                Ok(n) => {
                                    if ctrl.in_buf.len().saturating_add(n) > MAX_INBOUND_BUF {
                                        drop_controller = true;
                                        protocol_abort = true;
                                        break;
                                    }
                                    ctrl.in_buf.extend_from_slice(&read_buf[..n]);
                                }
                                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                                Err(_) => {
                                    drop_controller = true;
                                    break;
                                }
                            }
                        }
                        // Process every complete frame already received, even if the peer
                        // closed right after sending (e.g. `conn.kill(); drop(conn);`).
                        if !protocol_abort {
                            loop {
                                match try_extract_frame(&mut ctrl.in_buf) {
                                    Ok(Some(payload)) => match decode_client_payload(&payload) {
                                        Ok(ClientMsg::Input(data)) => {
                                            if alive && !pty_eof {
                                                pty_in_buf.extend(data);
                                            }
                                        }
                                        Ok(ClientMsg::Resize { cols: c, rows: r }) => {
                                            cols = c.max(1);
                                            rows = r.max(1);
                                            set_winsize(pty_master.as_raw_fd(), cols, rows);
                                        }
                                        Ok(ClientMsg::Signal(sig)) => {
                                            if alive {
                                                signal_process_group(child_pid, sig);
                                            }
                                        }
                                        Ok(ClientMsg::Kill) => {
                                            explicit_kill = true;
                                            break;
                                        }
                                        Ok(ClientMsg::Attach { .. }) | Err(_) => {
                                            drop_controller = true;
                                            break;
                                        }
                                    },
                                    Ok(None) => break,
                                    Err(_) => {
                                        drop_controller = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if !explicit_kill
                        && !drop_controller
                        && (rev & (libc::POLLHUP | libc::POLLERR) != 0)
                        && (rev & libc::POLLIN == 0)
                    {
                        drop_controller = true;
                    }
                    if !explicit_kill
                        && !drop_controller
                        && !ctrl.out_buf.is_empty()
                        && ctrl.flush_out().is_err()
                    {
                        drop_controller = true;
                    }
                }
            }
            if explicit_kill {
                terminate_child(child_pid, &mut alive, &mut exit_code);
                break;
            }
            if drop_controller {
                controller = None;
            }

            // 4. Service pending clients awaiting Attach authentication.
            let mut idx = 0usize;
            while idx < pending.len() {
                let pfd_idx = pending_start + idx;
                let rev = pfds.get(pfd_idx).map(|p| p.revents).unwrap_or(0);
                if rev & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
                    idx += 1;
                    continue;
                }
                let mut remove = false;
                let mut attach_req: Option<([u8; 16], u64)> = None;
                {
                    let p = &mut pending[idx];
                    loop {
                        match read_fd(p.stream.as_raw_fd(), &mut read_buf) {
                            Ok(0) => {
                                remove = true;
                                break;
                            }
                            Ok(n) => {
                                if p.in_buf.len().saturating_add(n) > MAX_INBOUND_BUF {
                                    send_error_and_close(&p.stream, "frame too large");
                                    remove = true;
                                    break;
                                }
                                p.in_buf.extend_from_slice(&read_buf[..n]);
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                remove = true;
                                break;
                            }
                        }
                    }
                    if !remove {
                        match try_extract_frame(&mut p.in_buf) {
                            Ok(Some(payload)) => match decode_client_payload(&payload) {
                                Ok(ClientMsg::Attach { nonce, last_seq }) => {
                                    attach_req = Some((nonce, last_seq));
                                }
                                _ => {
                                    send_error_and_close(&p.stream, "expected Attach frame");
                                    remove = true;
                                }
                            },
                            Ok(None) => {}
                            Err(e) => {
                                send_error_and_close(&p.stream, &e.to_string());
                                remove = true;
                            }
                        }
                    }
                }

                if let Some((nonce, last_seq)) = attach_req {
                    let p = pending.swap_remove(idx);
                    // Verify same-UID peer credentials AND constant-time nonce.
                    let uid_ok = peer_uid(p.stream.as_raw_fd())
                        .and_then(|actual| verify_peer_uid(expected_uid, actual));
                    if let Err(e) = uid_ok {
                        send_error_and_close(&p.stream, &e.to_string());
                        continue;
                    }
                    if !constant_time_eq(&nonce, &cfg.nonce) {
                        send_error_and_close(&p.stream, "invalid shim nonce");
                        continue;
                    }

                    ever_attached = true;
                    let mut ctrl = Controller {
                        stream: p.stream,
                        in_buf: p.in_buf,
                        out_buf: VecDeque::new(),
                        out_cap,
                    };

                    // Send Attached header.
                    let attached = ShimMsg::Attached {
                        pid: child_pid,
                        cols,
                        rows,
                        base_seq: ring.base_seq(),
                        next_seq: ring.next_seq(),
                        dropped_bytes: ring.dropped_bytes(),
                        alive,
                        exit_code,
                    };
                    let mut ok = ctrl.enqueue_msg(&attached);

                    // Replay unread ring bytes in chunks.
                    if ok {
                        let (start_seq, replay, _gap) = ring.read_since(last_seq);
                        let mut cursor = start_seq;
                        for chunk in replay.chunks(MAX_OUTPUT_CHUNK_BYTES) {
                            cursor = cursor.saturating_add(chunk.len() as u64);
                            if !ctrl.enqueue_msg(&ShimMsg::Output {
                                seq: cursor,
                                data: chunk.to_vec(),
                            }) {
                                ok = false;
                                break;
                            }
                        }
                    }

                    // If child already exited, notify immediately after replay.
                    if ok && !alive {
                        ok = ctrl.enqueue_msg(&ShimMsg::Exited { code: exit_code });
                    }

                    if ok {
                        let _ = ctrl.flush_out();
                        controller = Some(ctrl);
                    }
                } else if remove {
                    pending.swap_remove(idx);
                } else {
                    idx += 1;
                }
            }

            // Flush any immediately writable controller output (including newly attached replay).
            if let Some(ref mut ctrl) = controller {
                if !ctrl.out_buf.is_empty() && ctrl.flush_out().is_err() {
                    controller = None;
                }
            }

            // Immediately try to flush newly queued PTY input without waiting for next poll.
            if !pty_in_buf.is_empty() && !pty_eof {
                while !pty_in_buf.is_empty() {
                    let (first, second) = pty_in_buf.as_slices();
                    let chunk = if !first.is_empty() { first } else { second };
                    match write_fd(pty_master.as_raw_fd(), chunk) {
                        Ok(0) => {
                            pty_in_buf.clear();
                            break;
                        }
                        Ok(n) => {
                            pty_in_buf.drain(..n);
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            pty_in_buf.clear();
                            break;
                        }
                    }
                }
            }
        }

        drop(controller);
        drop(pending);
        drop(listener);
        drop(pty_master);
        cleanup_files(&cfg.sock_path, &cfg.lock_path);
        Ok(())
    }
}

#[cfg(unix)]
pub use unix_impl::{peer_uid, run_server};

#[cfg(not(unix))]
pub fn run_server(_cfg: &ShimConfig, _report_ready: bool) -> Result<(), ShimError> {
    Err(ShimError::Unsupported(
        "server requires Unix domain sockets and POSIX PTYs".into(),
    ))
}
