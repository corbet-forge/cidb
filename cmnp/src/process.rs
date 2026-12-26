//! Bounded child execution for moon probes and moon runs.
//!
//! The environment is always explicit, stdin is always null, and every child
//! runs under a deadline inside its own process group; expiry or interruption
//! terminates the whole group. Captured output is capped at 16 MiB.
use crate::{failure, validate_command, Environment, Result, INTERRUPTED};
use process_wrap::std::{ChildWrapper, CommandWrap};
use serde_json::json;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

pub struct Runner {
    pub root: PathBuf,
    pub environment: Environment,
    pub(crate) deadline: Instant,
    /// For a runner whose captured commands only ask (versions, paths): one that ran out of time is asked once more, until
    /// this second deadline, which all commands of the runner share. A loaded machine then answers late instead of losing
    /// the check's cached result. An answer is never remembered from here, and a command that fails is not asked again.
    pub(crate) again: Option<Instant>,
}

/// Whether a command ran and ended with its own non-zero status: the one failure that says something about the tool,
/// not about this moment.
pub(crate) fn exited_unsuccessfully(error: &(dyn std::error::Error + Send + Sync)) -> bool {
    error.to_string().contains(" failed: exit status: ")
}

struct OwnedChild(Box<dyn ChildWrapper>);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
    }
}

impl Runner {
    pub fn new(root: PathBuf, environment: Environment, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| failure("Deadline is out of range"))?;
        Ok(Self {
            root,
            environment,
            deadline,
            again: None,
        })
    }

    fn command_event(&self, value: serde_json::Value) {
        crate::event(value);
    }

    pub fn run(&self, argv: &[String], capture: bool) -> Result<String> {
        let answer = self.run_once(argv, capture);
        let Some(again) = self.again else {
            return answer;
        };
        let now = Instant::now();
        if answer.is_ok()
            || !capture
            || INTERRUPTED.load(Ordering::SeqCst)
            || now < self.deadline
            || now >= again
        {
            return answer;
        }
        self.command_event(json!({"event":"probe-again", "executable":argv.first().and_then(|a| Path::new(a).file_name()).map(|s| s.to_string_lossy()), "seconds":(again - now).as_secs()}));
        Self::new(self.root.clone(), self.environment.clone(), again - now)?.run_once(argv, capture)
    }

    fn run_once(&self, argv: &[String], capture: bool) -> Result<String> {
        validate_command(argv)?;
        if INTERRUPTED.load(Ordering::SeqCst) || Instant::now() >= self.deadline {
            return Err(failure("Command interrupted or total deadline exceeded"));
        }
        #[cfg(unix)]
        {
            Ok(String::from_utf8(self.run_unix_bytes(argv, capture)?)?
                .trim()
                .to_owned())
        }
        #[cfg(not(unix))]
        {
            let _ = capture;
            Err(failure("Moon execution requires the verified Unix backend"))
        }
    }

    /// Machine output (notably NUL-delimited paths) must not be trimmed.
    #[cfg(unix)]
    pub fn run_raw(&self, argv: &[String]) -> Result<String> {
        validate_command(argv)?;
        Ok(String::from_utf8(self.run_unix_bytes(argv, true)?)?)
    }

    #[cfg(not(unix))]
    pub fn run_raw(&self, _argv: &[String]) -> Result<String> {
        Err(failure("Moon execution requires the verified Unix backend"))
    }

    #[cfg(unix)]
    fn run_unix_bytes(&self, argv: &[String], capture: bool) -> Result<Vec<u8>> {
        let started = Instant::now();
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .current_dir(&self.root)
            .env_clear()
            .envs(&self.environment);
        command
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .stdout(if capture {
                Stdio::piped()
            } else {
                Stdio::inherit()
            });
        let mut command = CommandWrap::from(command);
        #[cfg(unix)]
        command.wrap(process_wrap::std::ProcessGroup::leader());
        let mut child = OwnedChild(command.spawn()?);
        let reader = if capture {
            let stdout = child
                .0
                .stdout()
                .take()
                .ok_or_else(|| failure("Missing captured stdout"))?;
            let (send, receive) = mpsc::channel();
            thread::spawn(move || {
                let mut bytes = Vec::new();
                let result = stdout
                    .take(16 * 1024 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes);
                let _ = send.send(result);
            });
            Some(receive)
        } else {
            None
        };
        let status = loop {
            if INTERRUPTED.load(Ordering::SeqCst) || Instant::now() >= self.deadline {
                #[cfg(unix)]
                {
                    let _ = child.0.signal(15);
                    // The wrapped task is an executor with its own TERM to KILL
                    // grace (10 s) for the process tree it owns. Waiting less
                    // than that would kill it before its cleanup finishes and
                    // orphan the task's descendants.
                    let grace = Instant::now() + Duration::from_secs(20);
                    while Instant::now() < grace {
                        if child.0.try_wait()?.is_some() {
                            break;
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                let _ = child.0.start_kill();
                let _ = child.0.wait();
                return Err(failure(
                    "Command interrupted or timed out; its owned process group was terminated",
                ));
            }
            if let Some(status) = child.0.try_wait()? {
                break status;
            }
            thread::sleep(Duration::from_millis(20));
        };
        // Do not let detached descendants retain pipes or the shared project cache.
        let _ = child.0.start_kill();
        self.command_event(
            json!({"event":"command", "executable":Path::new(&argv[0]).file_name().map(|s|s.to_string_lossy()), "seconds":started.elapsed().as_secs_f64(), "exit_code":status.code()}),
        );
        if !status.success() {
            return Err(failure(format!(
                "{} failed: {status}",
                Path::new(&argv[0])
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            )));
        }
        if let Some(reader) = reader {
            let bytes = reader.recv_timeout(Duration::from_secs(10)).map_err(|_| {
                failure("Captured output did not close after command termination")
            })??;
            if bytes.len() > 16 * 1024 * 1024 {
                return Err(failure("Captured command output exceeded 16 MiB"));
            }
            return Ok(bytes);
        }
        Ok(Vec::new())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Vec<String> {
        vec!["sh".into(), "-c".into(), script.into()]
    }

    fn asking(root: &Path, first: u64, again: u64) -> Runner {
        let environment = std::env::vars_os().collect();
        let mut runner =
            Runner::new(root.into(), environment, Duration::from_millis(first)).unwrap();
        runner.again = Some(Instant::now() + Duration::from_millis(again));
        runner
    }

    #[test]
    fn a_probe_that_ran_out_of_time_is_asked_again_and_a_failing_one_is_not() {
        let root = tempfile::tempdir().unwrap();
        let slow_once = "echo . >> asked; [ -e seen ] && echo late && exit 0; : > seen; sleep 30";
        let answer = asking(root.path(), 3_000, 60_000).run(&shell(slow_once), true);
        assert_eq!(answer.unwrap(), "late");
        std::fs::remove_file(root.path().join("asked")).unwrap();
        let failing = shell("echo . >> asked; exit 1");
        let error = asking(root.path(), 60_000, 60_000)
            .run(&failing, true)
            .unwrap_err();
        assert!(exited_unsuccessfully(error.as_ref()), "{error}");
        let asked = std::fs::read_to_string(root.path().join("asked")).unwrap();
        assert_eq!(asked.lines().count(), 1);
    }

    #[test]
    fn after_the_shared_time_is_used_up_a_later_probe_still_answers() {
        let root = tempfile::tempdir().unwrap();
        let runner = asking(root.path(), 0, 60_000);
        assert_eq!(runner.run(&shell("echo here"), true).unwrap(), "here");
        // The second deadline is shared too: once it is over, nothing is asked any more.
        let error = asking(root.path(), 0, 0)
            .run(&shell("echo here"), true)
            .unwrap_err();
        assert!(!exited_unsuccessfully(error.as_ref()), "{error}");
    }
}
