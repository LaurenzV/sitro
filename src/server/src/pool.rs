use crate::protocol::{Failure, FailureKind};
use crate::{OOM_WRAPPER, PAGE_LIMIT, STDERR_LIMIT, memory_limit_mb, prefixed, read_tail, tail};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Instant;

const MAX_IDLE: usize = 2;
const MAX_JOBS_PER_WORKER: u32 = 100;

pub(crate) struct Pool {
    name: &'static str,
    cwd: &'static str,
    command: fn(u64) -> Vec<String>,
    idle: Mutex<Vec<Worker>>,
}

struct Worker {
    pid: u32,
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    stderr: Option<JoinHandle<Vec<u8>>>,
    jobs: u32,
}

pub(crate) struct WorkRequest<'a> {
    pub(crate) id: u64,
    pub(crate) input: String,
    pub(crate) output: String,
    pub(crate) scale: String,
    pub(crate) pages: &'a [u32],
    pub(crate) annotations: bool,
    pub(crate) password: Option<&'a str>,
}

pub(crate) type PageFailures = Vec<(u32, Failure)>;

enum Outcome {
    Finished(Result<PageFailures, Failure>),
    ExitedSilently(String),
}

impl Pool {
    pub(crate) const fn new(
        name: &'static str,
        cwd: &'static str,
        command: fn(u64) -> Vec<String>,
    ) -> Self {
        Self {
            name,
            cwd,
            command,
            idle: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn run(
        &self,
        request: &WorkRequest,
        deadline: Option<Instant>,
    ) -> Result<PageFailures, Failure> {
        let line = request_line(request);
        if let Some(worker) = self.idle_worker() {
            match self.exchange(worker, request.id, &line, deadline) {
                Outcome::Finished(result) => return result,
                Outcome::ExitedSilently(_) => {}
            }
        }
        match self.exchange(self.spawn()?, request.id, &line, deadline) {
            Outcome::Finished(result) => result,
            Outcome::ExitedSilently(stderr) => Err(self.exited(&stderr)),
        }
    }

    fn idle_worker(&self) -> Option<Worker> {
        let mut idle = self.idle.lock().unwrap();
        while let Some(mut worker) = idle.pop() {
            if matches!(worker.child.try_wait(), Ok(None)) {
                return Some(worker);
            }
            worker.kill();
        }
        None
    }

    fn exchange(
        &self,
        mut worker: Worker,
        id: u64,
        line: &str,
        deadline: Option<Instant>,
    ) -> Outcome {
        if worker
            .stdin
            .write_all(line.as_bytes())
            .and_then(|_| worker.stdin.flush())
            .is_err()
        {
            return Outcome::ExitedSilently(worker.kill());
        }
        worker.jobs += 1;

        let mut failures = vec![];
        let mut replied = false;
        loop {
            let next = match deadline {
                Some(deadline) => worker
                    .lines
                    .recv_timeout(deadline.saturating_duration_since(Instant::now())),
                None => worker
                    .lines
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
            };
            let reply = match next {
                Ok(reply) => reply,
                Err(RecvTimeoutError::Timeout) => {
                    worker.kill();
                    return Outcome::Finished(Err(Failure::new(
                        FailureKind::Timeout,
                        "the render timed out",
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let stderr = worker.kill();
                    return if replied {
                        Outcome::Finished(Err(self.exited(&stderr)))
                    } else {
                        Outcome::ExitedSilently(stderr)
                    };
                }
            };
            let Some(reply) = Reply::parse(&reply) else {
                continue;
            };
            replied = true;
            if reply.id() != Some(id) {
                worker.kill();
                return Outcome::Finished(Err(Failure::new(
                    FailureKind::Internal,
                    format!("unexpected reply from {}", self.name),
                )));
            }
            match reply {
                Reply::Page {
                    number, message, ..
                } => {
                    failures.push((number, Failure::new(FailureKind::Backend, message)));
                }
                Reply::Done { .. } => {
                    self.release(worker);
                    return Outcome::Finished(Ok(failures));
                }
                Reply::Fail { message, .. } => {
                    self.release(worker);
                    return Outcome::Finished(Err(Failure::new(FailureKind::Backend, message)));
                }
                Reply::Dying { message, .. } => {
                    worker.kill();
                    return Outcome::Finished(Err(Failure::new(FailureKind::Crashed, message)));
                }
                Reply::Malformed => unreachable!(),
            }
        }
    }

    fn release(&self, mut worker: Worker) {
        let small = resident_mb(worker.pid).is_some_and(|mb| mb <= memory_limit_mb() / 2);
        let mut idle = self.idle.lock().unwrap();
        if small && worker.jobs < MAX_JOBS_PER_WORKER && idle.len() < MAX_IDLE {
            idle.push(worker);
        } else {
            drop(idle);
            worker.kill_now();
        }
    }

    fn exited(&self, stderr: &str) -> Failure {
        Failure::new(
            FailureKind::Crashed,
            format!("{} exited{}", self.name, prefixed(stderr)),
        )
    }

    fn spawn(&self) -> Result<Worker, Failure> {
        let mut child = Command::new("sh")
            .args(["-c", OOM_WRAPPER, "sh", "prlimit"])
            .arg(format!("--fsize={PAGE_LIMIT}"))
            .arg("--")
            .args((self.command)(memory_limit_mb()))
            .current_dir(self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| {
                Failure::new(
                    FailureKind::Internal,
                    format!("couldn't start {}: {e}", self.name),
                )
            })?;
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = child.stderr.take().unwrap();
        let stderr = thread::spawn(move || read_tail(stderr, STDERR_LIMIT * 4));
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in stdout.lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Worker {
            pid: child.id(),
            child,
            stdin,
            lines,
            stderr: Some(stderr),
            jobs: 0,
        })
    }
}

impl Worker {
    fn kill(mut self) -> String {
        self.kill_now();
        let stderr = self.stderr.take().and_then(|t| t.join().ok());
        tail(&stderr.unwrap_or_default())
    }

    fn kill_now(&mut self) {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", self.pid)])
            .stderr(Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Reply {
    Page {
        id: u64,
        number: u32,
        message: String,
    },
    Done {
        id: u64,
    },
    Fail {
        id: u64,
        message: String,
    },
    Dying {
        id: u64,
        message: String,
    },
    Malformed,
}

impl Reply {
    fn parse(line: &str) -> Option<Self> {
        let (kind, rest) = line.split_once(' ')?;
        if !matches!(kind, "page" | "done" | "fail" | "dying") {
            return None;
        }
        let (id, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let Ok(id) = id.parse() else {
            return Some(Reply::Malformed);
        };
        Some(match kind {
            "page" => {
                let (number, message) = rest.split_once(' ').unwrap_or((rest, ""));
                match number.parse() {
                    Ok(number) => Reply::Page {
                        id,
                        number,
                        message: unescape(message),
                    },
                    Err(_) => Reply::Malformed,
                }
            }
            "done" => Reply::Done { id },
            "fail" => Reply::Fail {
                id,
                message: unescape(rest),
            },
            _ => Reply::Dying {
                id,
                message: unescape(rest),
            },
        })
    }

    fn id(&self) -> Option<u64> {
        match self {
            Reply::Page { id, .. }
            | Reply::Done { id }
            | Reply::Fail { id, .. }
            | Reply::Dying { id, .. } => Some(*id),
            Reply::Malformed => None,
        }
    }
}

fn resident_mb(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kilobytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kilobytes / 1024)
}

fn request_line(request: &WorkRequest) -> String {
    let pages = if request.pages.is_empty() {
        "all".to_string()
    } else {
        request
            .pages
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        request.id,
        request.input,
        request.output,
        request.scale,
        pages,
        request.annotations as u8,
        hex(request.password.unwrap_or("").as_bytes()),
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unescape(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies() {
        assert!(matches!(
            Reply::parse("page 7 2 broken\\nstream"),
            Some(Reply::Page { id: 7, number: 2, message }) if message == "broken\nstream"
        ));
        assert!(matches!(
            Reply::parse("done 7"),
            Some(Reply::Done { id: 7 })
        ));
        assert!(matches!(
            Reply::parse("fail 7 wrong password"),
            Some(Reply::Fail { id: 7, message }) if message == "wrong password"
        ));
        assert!(matches!(Reply::parse("done x"), Some(Reply::Malformed)));
        assert!(matches!(Reply::parse("page 7 x y"), Some(Reply::Malformed)));
        assert!(Reply::parse("Warning: something").is_none());
        assert!(Reply::parse("done").is_none());
    }
}
