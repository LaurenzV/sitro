use crate::RenderError;
use crate::protocol::{self, Request, Response};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};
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
const START_FAILURE_TTL: Duration = Duration::from_secs(10);
const STDERR_LIMIT: usize = 4096;
const DOCKER_LOCATIONS: &[&str] = &[
    "/usr/local/bin/docker",
    "/opt/homebrew/bin/docker",
    "/usr/bin/docker",
    "/Applications/Docker.app/Contents/Resources/bin/docker",
];

#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub(crate) image: String,
    pub(crate) docker: Option<PathBuf>,
    pub(crate) platform: Option<String>,
    pub(crate) pull: bool,
    pub(crate) max_jobs: usize,
    pub(crate) job_memory_mb: Option<u64>,
    pub(crate) container_memory_mb: Option<u64>,
}

pub(crate) struct Docker {
    config: Config,
    connection: Mutex<Option<Arc<Connection>>>,
    start_failure: Mutex<Option<(Instant, String)>>,
    next_id: AtomicU64,
    slots: Slots,
    available: Mutex<Option<(bool, Instant)>>,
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
    Retry,
    Error(RenderError),
}

impl Docker {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            slots: Slots::new(config.max_jobs),
            config,
            connection: Mutex::new(None),
            start_failure: Mutex::new(None),
            next_id: AtomicU64::new(1),
            available: Mutex::new(None),
        }
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn is_available(&self) -> bool {
        let mut checked = self.available.lock().unwrap();
        match *checked {
            Some((true, _)) => return true,
            Some((false, at)) if at.elapsed() < START_FAILURE_TTL => return false,
            _ => {}
        }
        let available = find_docker(self.config.docker.as_deref()).is_some_and(|docker| {
            let mut info = Command::new(docker);
            info.args(["info", "--format", "{{.ServerVersion}}"]);
            run(info, INSPECT_TIMEOUT).is_ok_and(|(status, _)| status.success())
        });
        *checked = Some((available, Instant::now()));
        available
    }

    pub(crate) fn request(
        &self,
        request: Request,
        timeout: Option<Duration>,
    ) -> Result<Vec<Response>, RenderError> {
        let body = request.encode();
        if body.len() > protocol::MAX_FRAME {
            return Err(RenderError::Unsupported(
                "the document is too large to send to the Docker container".into(),
            ));
        }
        self.connection()?;
        let _slot = self.slots.acquire();
        let result = match self.attempt(&request, &body, timeout) {
            Err(Failure::Retry) => self.attempt(&request, &body, timeout),
            result => result,
        };
        result.map_err(|e| match e {
            Failure::Retry => RenderError::Crashed("the Docker container exited".into()),
            Failure::Error(e) => e,
        })
    }

    fn attempt(
        &self,
        request: &Request,
        body: &[u8],
        timeout: Option<Duration>,
    ) -> Result<Vec<Response>, Failure> {
        let connection = self.connection().map_err(Failure::Error)?;
        let (id, pages) = match request {
            Request::Render(r) => (r.id, r.pages.as_slice()),
            Request::Versions { id } => (*id, [].as_slice()),
        };

        let (tx, rx) = mpsc::channel();
        connection.pending.lock().unwrap().insert(id, tx);
        if !connection.alive.load(Ordering::Acquire) {
            connection.pending.lock().unwrap().remove(&id);
            return Err(Failure::Retry);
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
            return Err(Failure::Retry);
        }

        let responses = collect(&rx, pages, timeout);
        if responses.is_err() {
            connection.pending.lock().unwrap().remove(&id);
        }
        let crashed = |message: &str| Failure::Error(RenderError::Crashed(message.into()));
        match responses {
            Ok(responses) => Ok(responses),
            Err(Collect::Disconnected { started: false }) => Err(Failure::Retry),
            Err(Collect::Disconnected { started: true })
                if connection.aborted.load(Ordering::Acquire) =>
            {
                Err(Failure::Retry)
            }
            Err(Collect::Disconnected { started: true }) => {
                Err(crashed("the Docker container exited"))
            }
            Err(Collect::Timeout) => {
                connection.abort();
                Err(crashed("the Docker container stopped responding"))
            }
            Err(Collect::TooLarge) => {
                connection.abort();
                Err(crashed("the Docker container sent more data than expected"))
            }
        }
    }

    fn connection(&self) -> Result<Arc<Connection>, RenderError> {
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
        let mut start_failure = self.start_failure.lock().unwrap();
        if let Some((at, message)) = start_failure.as_ref()
            && at.elapsed() < START_FAILURE_TTL
        {
            return Err(RenderError::DockerUnavailable(message.clone()));
        }
        match Connection::start(&self.config) {
            Ok(new) => {
                *start_failure = None;
                let new = Arc::new(new);
                self.slots.resize(self.config.max_jobs.min(new.slots));
                *connection = Some(new.clone());
                Ok(new)
            }
            Err(message) => {
                *start_failure = Some((Instant::now(), message.clone()));
                Err(RenderError::DockerUnavailable(message))
            }
        }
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
    fn start(config: &Config) -> Result<Self, String> {
        let docker = find_docker(config.docker.as_deref()).ok_or_else(|| {
            "couldn't find the `docker` command; install Docker or set SITRO_DOCKER".to_string()
        })?;
        ensure_image(&docker, config)?;

        let mut command = Command::new(&docker);
        command
            .args(["run", "--rm", "-i", "--init", "--pull", "never"])
            .args(["--label", &format!("sitro.pid={}", std::process::id())])
            .args(["--network", "none", "--cap-drop", "ALL"])
            .args(["--security-opt", "no-new-privileges"])
            .arg(format!(
                "--pids-limit={}",
                (config.max_jobs * 512).max(4096)
            ));
        if let Some(platform) = &config.platform {
            command.args(["--platform", platform]);
        }
        if let Some(megabytes) = config.job_memory_mb {
            command.args(["--env", &format!("SITRO_JOB_MEMORY_MB={megabytes}")]);
        }
        if let Some(megabytes) = config.container_memory_mb {
            command.arg(format!("--memory={megabytes}m"));
        }
        let mut child = command
            .arg(&config.image)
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

fn find_docker(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then(|| path.to_path_buf());
    }
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("docker"))
            .find(|p| p.is_file())
    });
    on_path.or_else(|| {
        let home = std::env::var_os("HOME").map(|h| Path::new(&h).join(".docker/bin/docker"));
        home.into_iter()
            .chain(DOCKER_LOCATIONS.iter().map(PathBuf::from))
            .find(|p| p.is_file())
    })
}

fn ensure_image(docker: &Path, config: &Config) -> Result<(), String> {
    let mut inspect = Command::new(docker);
    inspect.args(["image", "inspect"]);

    if let Some(platform) = &config.platform {
        inspect.args(["--platform", platform]);
    }

    inspect.arg(&config.image);
    let (status, _) =
        run(inspect, INSPECT_TIMEOUT).map_err(|e| format!("failed to run Docker: {e}"))?;

    if status.success() {
        return Ok(());
    }

    if !config.pull {
        let platform = config
            .platform
            .as_ref()
            .map_or(String::new(), |p| format!(" for {p}"));

        return Err(format!(
            "the image {} isn't available locally{platform}, and pulling is disabled",
            config.image
        ));
    }

    let mut pull = Command::new(docker);
    pull.arg("pull");
    if let Some(platform) = &config.platform {
        pull.args(["--platform", platform]);
    }
    pull.arg(&config.image);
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
