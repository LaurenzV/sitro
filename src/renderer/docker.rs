use crate::protocol::{self, Request, Response};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, BufWriter, Read};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const RESPONSE_GRACE: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(120);
const INSPECT_TIMEOUT: Duration = Duration::from_secs(60);
const PULL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_JOB_BYTES: u64 = 8 << 30;
const STDERR_LIMIT: usize = 4096;

pub(crate) struct Docker {
    image: String,
    max_jobs: usize,
    connection: Mutex<Option<Arc<Connection>>>,
    next_id: AtomicU64,
    slots: Slots,
}

struct Connection {
    child: Mutex<Child>,
    stdin: Mutex<BufWriter<ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, Sender<Response>>>>,
    alive: Arc<AtomicBool>,
    aborted: AtomicBool,
    slots: usize,
}

enum Failure {
    Retry(String),
    Other(String),
}

impl Docker {
    pub(crate) fn new(image: String, max_jobs: usize) -> Self {
        Self {
            image,
            max_jobs: max_jobs.max(1),
            connection: Mutex::new(None),
            next_id: AtomicU64::new(1),
            slots: Slots::new(max_jobs),
        }
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn request(
        &self,
        request: Request,
        timeout: Option<Duration>,
    ) -> Result<Vec<Response>, String> {
        let body = request.encode();
        if body.len() > protocol::MAX_FRAME {
            return Err("the document is too large to send to the Docker container".into());
        }
        self.connection()?;
        let _slot = self.slots.acquire();
        match self.attempt(&request, &body, timeout) {
            Err(Failure::Retry(_)) => self.attempt(&request, &body, timeout),
            result => result,
        }
        .map_err(|e| match e {
            Failure::Retry(m) | Failure::Other(m) => m,
        })
    }

    fn attempt(
        &self,
        request: &Request,
        body: &[u8],
        timeout: Option<Duration>,
    ) -> Result<Vec<Response>, Failure> {
        let connection = self.connection().map_err(Failure::Other)?;
        let (id, pages) = match request {
            Request::Render(r) => (r.id, r.pages.as_slice()),
            Request::Versions { id } => (*id, [].as_slice()),
        };
        let exited = || Failure::Retry("the Docker container exited".into());

        let (tx, rx) = mpsc::channel();
        connection.pending.lock().unwrap().insert(id, tx);
        if !connection.alive.load(Ordering::Acquire) {
            connection.pending.lock().unwrap().remove(&id);
            return Err(exited());
        }
        let (written_tx, written_rx) = mpsc::channel::<()>();
        {
            let connection = connection.clone();
            thread::spawn(move || {
                if written_rx.recv_timeout(WRITE_TIMEOUT) == Err(RecvTimeoutError::Timeout) {
                    connection.abort();
                }
            });
        }
        let written = {
            let mut stdin = connection.stdin.lock().unwrap();
            protocol::write_frame(&mut *stdin, body)
        };
        drop(written_tx);
        if written.is_err() {
            connection.pending.lock().unwrap().remove(&id);
            connection.shut_down();
            return Err(exited());
        }

        let responses = collect(&rx, pages, timeout);
        if responses.is_err() {
            connection.pending.lock().unwrap().remove(&id);
        }
        match responses {
            Ok(responses) => Ok(responses),
            Err(Collect::Disconnected { started: false }) => Err(exited()),
            Err(Collect::Disconnected { started: true })
                if connection.aborted.load(Ordering::Acquire) =>
            {
                Err(exited())
            }
            Err(Collect::Disconnected { started: true }) => {
                Err(Failure::Other("the Docker container exited".into()))
            }
            Err(Collect::Timeout) => {
                connection.abort();
                Err(Failure::Other(
                    "the Docker container stopped responding".into(),
                ))
            }
            Err(Collect::TooLarge) => {
                connection.abort();
                Err(Failure::Other(
                    "the Docker container sent more data than expected".into(),
                ))
            }
        }
    }

    fn connection(&self) -> Result<Arc<Connection>, String> {
        let mut connection = self.connection.lock().unwrap();
        if let Some(c) = connection
            .as_ref()
            .filter(|c| c.alive.load(Ordering::Acquire))
        {
            return Ok(c.clone());
        }
        if let Some(old) = connection.take() {
            old.shut_down();
        }
        let new = Arc::new(Connection::start(&self.image)?);
        self.slots.resize(self.max_jobs.min(new.slots));
        *connection = Some(new.clone());
        Ok(new)
    }
}

enum Collect {
    Disconnected { started: bool },
    Timeout,
    TooLarge,
}

fn collect(
    rx: &Receiver<Response>,
    pages: &[u32],
    timeout: Option<Duration>,
) -> Result<Vec<Response>, Collect> {
    let mut responses = vec![];
    let mut started = false;
    let mut received = HashSet::new();
    let mut bytes = 0u64;
    let mut deadline = Instant::now().checked_add(STARTUP_TIMEOUT);
    loop {
        let next = match deadline {
            Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let response = match next {
            Ok(response) => response,
            Err(RecvTimeoutError::Disconnected) => return Err(Collect::Disconnected { started }),
            Err(RecvTimeoutError::Timeout) => return Err(Collect::Timeout),
        };
        match &response {
            Response::Started { .. } => {
                if !started {
                    started = true;
                    deadline = timeout.and_then(|t| {
                        Instant::now()
                            .checked_add(t)
                            .and_then(|d| d.checked_add(RESPONSE_GRACE))
                    });
                }
                continue;
            }
            Response::Page { number, png, .. } => {
                if !pages.is_empty() && !pages.contains(number) || !received.insert(*number) {
                    continue;
                }
                bytes += png.len() as u64;
                if bytes > MAX_JOB_BYTES {
                    return Err(Collect::TooLarge);
                }
            }
            _ => {}
        }
        let last = response.is_last();
        responses.push(response);
        if last {
            return Ok(responses);
        }
    }
}

impl Connection {
    fn start(image: &str) -> Result<Self, String> {
        ensure_image(image)?;
        let mut child = Command::new("docker")
            .args(["run", "--rm", "-i", "--init"])
            .args(["--label", &format!("sitro.pid={}", std::process::id())])
            .args(["--network", "none", "--cap-drop", "ALL"])
            .args([
                "--security-opt",
                "no-new-privileges",
                "--pids-limit",
                "4096",
            ])
            .arg(image)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start Docker: {e}"))?;
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = Arc::new(Mutex::new(Vec::new()));
        {
            let stderr = stderr.clone();
            let mut pipe = child.stderr.take().unwrap();
            thread::spawn(move || {
                let mut chunk = [0; 4096];
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut kept = stderr.lock().unwrap();
                    kept.extend_from_slice(&chunk[..n]);
                    let excess = kept.len().saturating_sub(STDERR_LIMIT);
                    kept.drain(..excess);
                }
            });
        }

        let pending: Arc<Mutex<HashMap<u64, Sender<Response>>>> = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (hello_tx, hello_rx) = mpsc::channel();
        {
            let pending = pending.clone();
            let alive = alive.clone();
            thread::spawn(move || {
                let hello = protocol::read_hello(&mut stdout);
                let greeted = matches!(&hello, Ok(h) if h.version == protocol::VERSION);
                let _ = hello_tx.send(hello);
                if greeted {
                    while let Ok(Some(body)) = protocol::read_frame(&mut stdout) {
                        let Ok(response) = Response::decode(&body) else {
                            break;
                        };
                        let mut pending = pending.lock().unwrap();
                        let id = response.id();
                        let last = response.is_last();
                        if let Some(tx) = pending.get(&id) {
                            let _ = tx.send(response);
                        }
                        if last {
                            pending.remove(&id);
                        }
                    }
                }
                alive.store(false, Ordering::Release);
                pending.lock().unwrap().clear();
            });
        }

        let fail = |child: &mut Child, message: String| {
            let _ = child.kill();
            let _ = child.wait();
            let stderr = String::from_utf8_lossy(&stderr.lock().unwrap())
                .trim()
                .to_string();
            if stderr.is_empty() {
                Err(message)
            } else {
                Err(format!("{message}: {stderr}"))
            }
        };
        let hello = match hello_rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(hello)) if hello.version == protocol::VERSION => hello,
            Ok(Ok(hello)) => {
                return fail(
                    &mut child,
                    format!(
                        "the Docker image speaks protocol {}, but this sitro needs {}",
                        hello.version,
                        protocol::VERSION
                    ),
                );
            }
            Ok(Err(e)) => {
                return fail(
                    &mut child,
                    format!("the Docker container didn't start: {e}"),
                );
            }
            Err(_) => {
                return fail(
                    &mut child,
                    format!(
                        "timed out waiting for the Docker container after {} seconds",
                        STARTUP_TIMEOUT.as_secs()
                    ),
                );
            }
        };

        Ok(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(BufWriter::new(stdin)),
            pending,
            alive,
            aborted: AtomicBool::new(false),
            slots: (hello.slots as usize).max(1),
        })
    }

    fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
        self.shut_down();
    }

    fn shut_down(&self) {
        self.alive.store(false, Ordering::Release);
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn ensure_image(image: &str) -> Result<(), String> {
    let mut inspect = Command::new("docker");
    inspect.args(["image", "inspect", image]);
    let (status, _) =
        run(inspect, INSPECT_TIMEOUT).map_err(|e| format!("failed to run Docker: {e}"))?;
    if status.success() {
        return Ok(());
    }

    let mut pull = Command::new("docker");
    pull.args(["pull", image]);
    let (status, stderr) =
        run(pull, PULL_TIMEOUT).map_err(|e| format!("failed to pull the Docker image: {e}"))?;
    if status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&stderr);
    let error = error.trim();
    Err(if error.is_empty() {
        format!("failed to pull the Docker image: {status}")
    } else {
        format!("failed to pull the Docker image: {error}")
    })
}

fn run(mut command: Command, timeout: Duration) -> Result<(ExitStatus, Vec<u8>), String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut pipe = child.stderr.take().unwrap();
    let stderr = thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0; 4096];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            kept.extend_from_slice(&chunk[..n]);
            let excess = kept.len().saturating_sub(STDERR_LIMIT);
            kept.drain(..excess);
        }
        kept
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("timed out after {} seconds", timeout.as_secs()));
        }
        thread::sleep(Duration::from_millis(20));
    };
    Ok((status, stderr.join().unwrap_or_default()))
}

struct Slots {
    state: Mutex<(usize, usize)>,
    released: Condvar,
}

struct Slot<'a>(&'a Slots);

impl Slots {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new((0, capacity.max(1))),
            released: Condvar::new(),
        }
    }

    fn resize(&self, capacity: usize) {
        self.state.lock().unwrap().1 = capacity.max(1);
        self.released.notify_all();
    }

    fn acquire(&self) -> Slot<'_> {
        let mut state = self.state.lock().unwrap();
        while state.0 >= state.1 {
            state = self.released.wait(state).unwrap();
        }
        state.0 += 1;
        Slot(self)
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().0 -= 1;
        self.0.released.notify_one();
    }
}
