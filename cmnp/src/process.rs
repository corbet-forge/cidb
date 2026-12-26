//! Bounded child execution for moon probes and moon runs.
//!
//! The environment is always explicit, stdin is always null, and every child
//! runs under a deadline inside its own process group; expiry or interruption
//! terminates the whole group. A question has no limit of its own besides the
//! job's: what ends it is that it stands still (no output and no processor). Captured output is capped at 16 MiB.
use crate::{failure, validate_command, Environment, Result, INTERRUPTED};
use process_wrap::std::{ChildWrapper, CommandWrap};
use serde_json::json;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub struct Runner {
    pub root: PathBuf,
    pub environment: Environment,
    pub(crate) deadline: Instant,
    /// For a runner whose commands only ask (versions, paths): one that neither writes output nor uses processor time for
    /// this long is stuck and is ended. A loaded machine answers late, and a late answer is an answer.
    pub(crate) quiet: Option<Duration>,
}

/// How long a question may stand still.
pub(crate) const STUCK: Duration = Duration::from_secs(15 * 60);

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
            quiet: None,
        })
    }

    /// A runner of questions: `job` is what the job has left, and each command ends only when it stands still.
    pub(crate) fn asking(root: PathBuf, environment: Environment, job: Duration) -> Result<Self> {
        let mut runner = Self::new(root, environment, job)?;
        runner.quiet = Some(STUCK);
        Ok(runner)
    }

    fn command_event(&self, value: serde_json::Value) {
        crate::event(value);
    }

    pub fn run(&self, argv: &[String], capture: bool) -> Result<String> {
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
        let said = Arc::new(AtomicU64::new(0));
        let reader = if capture {
            let stdout = child
                .0
                .stdout()
                .take()
                .ok_or_else(|| failure("Missing captured stdout"))?;
            let (send, receive) = mpsc::channel();
            let said = said.clone();
            thread::spawn(move || {
                let mut bytes = Vec::new();
                let mut chunk = [0; 8192];
                let mut stdout = stdout.take(16 * 1024 * 1024 + 1);
                let result = loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) => break Ok(bytes),
                        Ok(read) => {
                            bytes.extend_from_slice(&chunk[..read]);
                            said.fetch_add(read as u64, Ordering::SeqCst);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(error) => break Err(error),
                    }
                };
                let _ = send.send(result);
            });
            Some(receive)
        } else {
            None
        };
        // The last sign of life (bytes written, processor time of the process group) and when it was seen.
        let group = child.0.id();
        let mut sign = (0, 0);
        let mut moved = started;
        let mut looked = started;
        let status = loop {
            let mut stuck = false;
            if let Some(quiet) = self.quiet {
                if looked.elapsed() >= (quiet / 10).min(Duration::from_secs(5)) {
                    looked = Instant::now();
                    let now = (said.load(Ordering::SeqCst), processor_ticks(group));
                    if now != sign {
                        sign = now;
                        moved = looked;
                    }
                    stuck = moved.elapsed() >= quiet;
                }
            }
            if stuck || INTERRUPTED.load(Ordering::SeqCst) || Instant::now() >= self.deadline {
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

/// Processor time of the processes of `group` and of the children they have waited for (Linux). Elsewhere only the
/// output says that a command lives.
#[cfg(unix)]
fn processor_ticks(group: u32) -> u64 {
    if !cfg!(target_os = "linux") {
        return 0;
    }
    let group = group.to_string();
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return 0;
    };
    processes
        .filter_map(|process| std::fs::read_to_string(process.ok()?.path().join("stat")).ok())
        .filter_map(|stat| {
            // The command name is parenthesised and may contain spaces.
            let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            (fields.get(2)? == &group.as_str()).then(|| {
                fields
                    .iter()
                    .skip(11)
                    .take(4)
                    .filter_map(|t| t.parse::<u64>().ok())
                    .sum::<u64>()
            })
        })
        .sum()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Vec<String> {
        vec!["sh".into(), "-c".into(), script.into()]
    }

    fn asking(root: &Path, quiet: u64) -> Runner {
        let environment = std::env::vars_os().collect();
        let mut runner = Runner::asking(root.into(), environment, Duration::from_secs(60)).unwrap();
        runner.quiet = Some(Duration::from_millis(quiet));
        runner
    }

    #[test]
    fn a_question_that_stands_still_is_ended_and_one_that_writes_is_not() {
        let root = tempfile::tempdir().unwrap();
        let error = asking(root.path(), 500)
            .run(&shell("sleep 30"), true)
            .unwrap_err();
        assert!(!exited_unsuccessfully(error.as_ref()), "{error}");
        let slow = "for i in 1 2 3 4 5 6 7 8; do echo $i; sleep 0.4; done";
        let answer = asking(root.path(), 1_500).run(&shell(slow), true).unwrap();
        assert!(answer.ends_with('8'), "{answer}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_question_that_works_silently_is_not_stuck() {
        let root = tempfile::tempdir().unwrap();
        let busy = "end=$(($(date +%s)+4)); while [ $(date +%s) -lt $end ]; do :; done; echo late";
        let answer = asking(root.path(), 1_500).run(&shell(busy), true);
        assert_eq!(answer.unwrap(), "late");
    }
}
