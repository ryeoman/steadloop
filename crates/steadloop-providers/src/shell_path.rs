//! Finds the agent CLIs when the daemon isn't started from a terminal.
//!
//! macOS starts apps and launchd services with `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, and systemd
//! user services get a similar one. The agent CLIs, and the tools that agents run, live in folders
//! that only the user's shell startup files add.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SHELL_TIMEOUT: Duration = Duration::from_secs(5);

const SYSTEM_DIRS: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
    "/usr/local/games",
    "/usr/games",
    "/snap/bin",
];

/// Install folders to search even if the shell can't be asked.
const HOME_BIN_DIRS: &[&str] = &[
    ".local/bin",
    ".cargo/bin",
    ".bun/bin",
    ".npm-global/bin",
    ".volta/bin",
];
const SHARED_BIN_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];

/// The `PATH` the daemon should use, or `None` to keep the current one.
///
/// A `PATH` that already goes beyond the system folders was set up by the user and is kept.
pub fn daemon_path() -> Option<OsString> {
    let current = std::env::var_os("PATH").unwrap_or_default();
    if !has_only_system_dirs(&current) {
        return None;
    }
    let shell_path = login_shell().and_then(|shell| path_from_shell(&shell, SHELL_TIMEOUT));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    merge(shell_path.as_deref(), &current, home.as_deref())
}

fn has_only_system_dirs(path: &OsStr) -> bool {
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .all(|dir| SYSTEM_DIRS.iter().any(|system| dir == Path::new(system)))
}

fn merge(shell_path: Option<&OsStr>, current: &OsStr, home: Option<&Path>) -> Option<OsString> {
    let known = home
        .into_iter()
        .flat_map(|home| HOME_BIN_DIRS.iter().map(move |dir| home.join(dir)))
        .chain(SHARED_BIN_DIRS.iter().map(PathBuf::from))
        .filter(|dir| dir.is_dir());

    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(shell_path.unwrap_or_default())
        .chain(std::env::split_paths(current))
        .chain(known)
    {
        // A relative entry would depend on the worktree that an agent runs in.
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()
}

fn login_shell() -> Option<PathBuf> {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .or_else(|| cfg!(target_os = "macos").then(|| PathBuf::from("/bin/zsh")))
}

/// Asks an interactive login shell for its `PATH`. It has to be interactive because installers
/// often write to `.zshrc` or `.bashrc`, which other shells skip.
#[cfg(unix)]
fn path_from_shell(shell: &Path, timeout: Duration) -> Option<OsString> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    const MARKER: &[u8] = b"__STEADLOOP_PATH__";

    let mut cmd = Command::new(shell);
    cmd.args(["-ilc", "echo; echo __STEADLOOP_PATH__; printenv PATH"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe. A new session keeps the interactive shell from taking
    // over the terminal, if there is one, and lets the whole group be killed below.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Startup files can print anything, so only the line after the marker counts.
        let mut lines = BufReader::new(stdout).split(b'\n').map_while(Result::ok);
        let path = lines
            .find(|line| line == MARKER)
            .and_then(|_| lines.next())
            .filter(|path| !path.is_empty());
        let _ = tx.send(path);
    });
    let path = rx.recv_timeout(timeout).ok().flatten();

    // SAFETY: the shell leads its own process group and hasn't been reaped yet.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.wait();
    path.map(OsString::from_vec)
}

#[cfg(not(unix))]
fn path_from_shell(_shell: &Path, _timeout: Duration) -> Option<OsString> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bare_system_path_is_replaced() {
        for path in [
            "",
            "/usr/bin:/bin:/usr/sbin:/sbin",
            "/usr/local/bin:/usr/bin",
        ] {
            assert!(has_only_system_dirs(OsStr::new(path)), "{path}");
        }
        for path in [
            "/opt/homebrew/bin:/usr/bin",
            "/usr/bin:/Users/me/.local/bin",
        ] {
            assert!(!has_only_system_dirs(OsStr::new(path)), "{path}");
        }
    }

    #[test]
    fn shell_order_wins_and_nothing_is_repeated() {
        let home = std::env::temp_dir().join(format!("steadloop-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();

        let merged = merge(
            Some(OsStr::new("/my/tools:/usr/bin:relative")),
            OsStr::new("/usr/bin:/bin"),
            Some(&home),
        )
        .unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(
            dirs[..4],
            [
                PathBuf::from("/my/tools"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                home.join(".local/bin"),
            ]
        );
        assert!(!dirs.contains(&home.join(".cargo/bin")));

        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    fn fake_shell(body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("steadloop-shell-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    // One test, because writing a script while another test forks can fail as "text file busy".
    #[cfg(unix)]
    #[test]
    fn reads_the_path_that_startup_files_set() {
        // Runs the real command line (`$2`) after printing like a startup file would.
        let shell = fake_shell("echo 'Welcome back!'\nPATH=/my/tools:/usr/bin:/bin\neval \"$2\"");
        let hangs = fake_shell("exec sleep 30");
        std::thread::sleep(Duration::from_millis(50));

        assert_eq!(
            path_from_shell(&shell, Duration::from_secs(10)),
            Some(OsString::from("/my/tools:/usr/bin:/bin"))
        );
        let started = std::time::Instant::now();
        assert_eq!(path_from_shell(&hangs, Duration::from_millis(200)), None);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            path_from_shell(Path::new("/no/such/shell"), Duration::from_secs(1)),
            None
        );

        let _ = std::fs::remove_file(shell);
        let _ = std::fs::remove_file(hangs);
    }
}
