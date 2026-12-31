//! Stays beside a sandboxed app and stands in for it.
//!
//! bwrap runs the app as a child, dies of a signal itself and passes none on;
//! proot ignores them. Without a launcher in front, `kill` or a timeout stops
//! the sandbox or nothing at all, and the app runs on. `--die-with-parent` is
//! no way out: it kills the app without a chance to clean up, also when the
//! shell that started it in the background exits.

use anyhow::{Context, Result};
use cram_core::mechanism::Mechanism;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

/// The signals passed on to the app.
const FORWARDED: [libc::c_int; 6] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGUSR1,
    libc::SIGUSR2,
];

/// How long a signal waits for the sandbox to die of the same one.
const GROUP_GRACE: Duration = Duration::from_millis(50);

/// Run `command`, built for `mechanism`, and return the app's exit code: 128
/// plus the signal when a signal ended it.
pub fn run(
    mechanism: &Mechanism,
    build: impl FnOnce(Option<i32>) -> Result<Command>,
) -> Result<i32> {
    // When bwrap dies before the app, the app becomes this process's child, so
    // its exit code is still there to read.
    // SAFETY: takes no pointers.
    unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };

    // bwrap reports the app's pid here.
    let pipe = match mechanism {
        Mechanism::Bwrap(_) => Some(std::io::pipe().context("creating a pipe for bwrap")?),
        _ => None,
    };
    let info_fd = pipe.as_ref().map(|(_, writer)| writer.as_raw_fd());
    let mut command = build(info_fd)?;

    let (signals, inherited_mask) = block_signals();
    // SAFETY: both calls are async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            libc::sigprocmask(libc::SIG_SETMASK, &inherited_mask, std::ptr::null_mut());
            if let Some(fd) = info_fd {
                libc::fcntl(fd, libc::F_SETFD, 0);
            }
            Ok(())
        });
    }
    let sandbox = command
        .spawn()
        .with_context(|| format!("failed to start {}", mechanism.name()))?
        .id() as libc::pid_t;

    let mut family = Family {
        sandbox: Some(sandbox),
        app: None,
        exit_code: None,
    };
    if let Some((reader, writer)) = pipe {
        drop(writer);
        family.app = reported_pid(reader);
    }

    loop {
        family.reap();
        if let Some(code) = family.exit_code {
            return Ok(code);
        }
        let Some(signal) = wait_for(&signals, None) else {
            continue;
        };
        if signal.number != libc::SIGCHLD {
            family.pass_on(&signal);
        }
    }
}

struct Family {
    /// bwrap or proot, until it is gone.
    sandbox: Option<libc::pid_t>,
    app: Option<libc::pid_t>,
    exit_code: Option<i32>,
}

impl Family {
    fn reap(&mut self) {
        while self.exit_code.is_none() {
            let mut status = 0;
            // SAFETY: `status` outlives the call.
            let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if pid <= 0 {
                return;
            }
            let signaled = libc::WIFSIGNALED(status);
            let code = if signaled {
                128 + libc::WTERMSIG(status)
            } else {
                libc::WEXITSTATUS(status)
            };
            if Some(pid) == self.app {
                self.exit_code = Some(code);
            } else if Some(pid) == self.sandbox {
                self.sandbox = None;
                // A sandbox that exits passes on the app's exit code. One that
                // was killed leaves the app running.
                if !signaled || self.app.is_none() {
                    self.exit_code = Some(code);
                }
            }
        }
    }

    fn pass_on(&mut self, signal: &Signal) {
        // A terminal signals the whole process group, so the app has it too.
        if signal.from_kernel {
            return;
        }
        // So does `kill` with a group, and systemd with a control group. bwrap
        // then dies of the same signal; the app should not get it twice.
        if self.app.is_some() && self.sandbox.is_some() {
            let mut child = empty_set();
            // SAFETY: `child` is an initialized set.
            unsafe { libc::sigaddset(&mut child, libc::SIGCHLD) };
            wait_for(&child, Some(GROUP_GRACE));
            self.reap();
            if self.sandbox.is_none() {
                return;
            }
        }
        let app = self.app.or_else(|| self.sandbox.and_then(first_child));
        // Before there is an app, the signal is for the sandbox.
        if let Some(pid) = app.or(self.sandbox) {
            // SAFETY: takes no pointers. The pid is not reaped yet, or proot's
            // child, which only proot reaps.
            unsafe { libc::kill(pid, signal.number) };
        }
    }
}

struct Signal {
    number: libc::c_int,
    from_kernel: bool,
}

fn empty_set() -> libc::sigset_t {
    // SAFETY: `sigemptyset` initializes the set.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        set
    }
}

/// Block the signals this process waits for. Returns them and the mask from
/// before, which the app gets.
fn block_signals() -> (libc::sigset_t, libc::sigset_t) {
    let mut set = empty_set();
    let mut before = empty_set();
    // SAFETY: both sets are initialized and outlive the calls.
    unsafe {
        libc::sigaddset(&mut set, libc::SIGCHLD);
        for signal in FORWARDED {
            libc::sigaddset(&mut set, signal);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &set, &mut before);
    }
    (set, before)
}

/// The next of `signals`, or `None` after `timeout`.
fn wait_for(signals: &libc::sigset_t, timeout: Option<Duration>) -> Option<Signal> {
    // SAFETY: all pointers are valid for the call; a null timeout waits forever.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let number = match timeout {
            None => libc::sigwaitinfo(signals, &mut info),
            Some(timeout) => {
                let mut spec: libc::timespec = std::mem::zeroed();
                spec.tv_nsec = timeout.subsec_nanos() as _;
                libc::sigtimedwait(signals, &mut info, &spec)
            }
        };
        (number > 0).then_some(Signal {
            number,
            from_kernel: info.si_code > 0,
        })
    }
}

/// The app's pid from what bwrap writes to `--info-fd`; it closes the pipe
/// before the app starts. `None` when bwrap failed before that.
fn reported_pid(mut reader: std::io::PipeReader) -> Option<libc::pid_t> {
    let mut info = String::new();
    reader.read_to_string(&mut info).ok()?;
    let info: serde_json::Value = serde_json::from_str(&info).ok()?;
    info.get("child-pid")?.as_i64()?.try_into().ok()
}

/// proot reports no pid, but the app is its only child.
fn first_child(parent: libc::pid_t) -> Option<libc::pid_t> {
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // `pid (name) state ppid ...`; the name can hold spaces and parentheses.
            let ppid = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
            (ppid.parse() == Ok(parent)).then_some(pid)
        })
}
