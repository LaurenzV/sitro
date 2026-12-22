#[path = "../../protocol.rs"]
#[allow(dead_code)]
mod protocol;

use protocol::{Failure, FailureKind, RenderRequest, Request, Response};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, BufReader, BufWriter, Read, Stdout};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const STDERR_LIMIT: usize = 4096;
const CAPTURE_LIMIT: usize = 1 << 20;
const PAGE_LIMIT: usize = protocol::MAX_FRAME - 64;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const KILL_GRACE: Duration = Duration::from_secs(10);
const VERSIONS_FILE: &str = "/opt/sitro/versions.txt";
// Backends get a higher OOM score than the server, so the kernel kills a render, not everything.
const OOM_WRAPPER: &str = "echo 1000 > /proc/self/oom_score_adj 2>/dev/null; exec \"$@\"";

type Output = Arc<Mutex<BufWriter<Stdout>>>;

fn main() {
    let slots = thread::available_parallelism().map_or(2, |n| n.get());
    let stdout: Output = Arc::new(Mutex::new(BufWriter::new(io::stdout())));
    if protocol::write_hello(&mut *stdout.lock().unwrap(), slots as u32).is_err() {
        return;
    }

    let slots = Arc::new(Slots::new(slots));
    let mut stdin = BufReader::new(io::stdin());

    while let Ok(Some(body)) = protocol::read_frame(&mut stdin) {
        let request = match Request::decode(&body) {
            Ok(request) => request,
            Err(_) => break,
        };
        let stdout = stdout.clone();
        let slots = slots.clone();
        thread::spawn(move || match request {
            Request::Versions { id } => send(
                &stdout,
                &Response::Versions {
                    id,
                    text: std::fs::read_to_string(VERSIONS_FILE)
                        .unwrap_or_else(|_| "unknown\n".to_string()),
                },
            ),
            Request::Render(request) => {
                let _slot = slots.acquire();
                send(&stdout, &Response::Started { id: request.id });
                render(request, &stdout);
            }
        });
    }
}

fn send(stdout: &Output, response: &Response) {
    let _ = protocol::write_frame(&mut *stdout.lock().unwrap(), &response.encode());
}

struct Slots {
    free: Mutex<usize>,
    released: Condvar,
}

struct Slot<'a>(&'a Slots);

impl Slots {
    fn new(count: usize) -> Self {
        Self {
            free: Mutex::new(count.max(1)),
            released: Condvar::new(),
        }
    }

    fn acquire(&self) -> Slot<'_> {
        let mut free = self.free.lock().unwrap();
        while *free == 0 {
            free = self.released.wait(free).unwrap();
        }
        *free -= 1;
        Slot(self)
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.released.notify_one();
    }
}

fn render(request: RenderRequest, stdout: &Output) {
    let id = request.id;
    let dir = PathBuf::from(format!("/tmp/sitro/{id}"));
    let deadline = (request.timeout_ms > 0)
        .then(|| Instant::now().checked_add(Duration::from_millis(request.timeout_ms)))
        .flatten();
    let job = Job {
        request: &request,
        dir: &dir,
        deadline,
        failed_pages: RefCell::default(),
        stderr: RefCell::default(),
    };
    let error = match std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(dir.join("file.pdf"), &request.pdf))
    {
        Ok(()) => job.run(),
        Err(e) => Some(Failure::new(FailureKind::Internal, e.to_string())),
    };

    let rendered = job.rendered_pages();
    let mut failed_pages = job.failed_pages.take();
    let mut sent = 0;
    for (&number, path) in &rendered {
        if failed_pages.contains_key(&number) {
            continue;
        }
        match std::fs::read(path) {
            Ok(png) if png.len() > PAGE_LIMIT => {
                failed_pages.insert(
                    number,
                    Failure::new(
                        FailureKind::Unsupported,
                        "the rendered page is too large to send",
                    ),
                );
            }
            Ok(png) if is_complete_png(&png) => {
                send(stdout, &Response::Page { id, number, png });
                sent += 1;
            }
            Ok(_) => {
                let reason = match &error {
                    Some(error) => format!("the page is incomplete: {}", error.message),
                    None => "the page is incomplete".to_string(),
                };
                failed_pages.insert(number, Failure::new(FailureKind::Backend, reason));
            }
            Err(e) => {
                failed_pages.insert(number, Failure::new(FailureKind::Internal, e.to_string()));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);

    let stderr = prefixed(&tail(&job.stderr.borrow()));
    if error.is_none() {
        for &number in &request.pages {
            if !rendered.contains_key(&number) {
                failed_pages.entry(number).or_insert_with(|| {
                    Failure::new(
                        FailureKind::Backend,
                        format!("no output for this page{stderr}"),
                    )
                });
            }
        }
    }
    for (number, failure) in failed_pages {
        send(
            stdout,
            &Response::PageFailed {
                id,
                number,
                failure,
            },
        );
    }
    let error = error.or_else(|| {
        (sent == 0 && request.pages.is_empty()).then(|| {
            Failure::new(
                FailureKind::Backend,
                format!("no pages were rendered{stderr}"),
            )
        })
    });
    send(stdout, &Response::Done { id, failure: error });
}

struct Job<'a> {
    request: &'a RenderRequest,
    dir: &'a Path,
    deadline: Option<Instant>,
    failed_pages: RefCell<BTreeMap<u32, Failure>>,
    stderr: RefCell<Vec<u8>>,
}

impl Job<'_> {
    fn run(&self) -> Option<Failure> {
        let r = self.request;
        if !(r.scale.is_finite() && r.scale > 0.0) {
            return Some(Failure::new(FailureKind::Unsupported, "invalid scale"));
        }
        if !r.annotations && matches!(r.backend.as_str(), "mupdf" | "pdfbox" | "serenity") {
            return Some(Failure::new(
                FailureKind::Unsupported,
                format!("{} can't hide annotations", r.backend),
            ));
        }

        match r.backend.as_str() {
            "pdfium" => self.pdfium(),
            "mupdf" => self.mupdf(),
            "poppler" => self.poppler(),
            "ghostscript" => self.ghostscript(),
            "pdfbox" => self.pdfbox(),
            "pdfjs" => self.pdfjs(),
            "serenity" => self.serenity(),
            other => Err(Failure::new(
                FailureKind::Unsupported,
                format!("unknown backend {other}"),
            )),
        }
        .err()
    }

    fn input(&self) -> String {
        self.dir.join("file.pdf").to_string_lossy().into_owned()
    }

    fn out(&self, name: &str) -> String {
        self.dir.join(name).to_string_lossy().into_owned()
    }

    fn dpi(&self) -> String {
        format!("{:.0}", self.request.scale * 72.0)
    }

    fn page_list(&self) -> Option<String> {
        if self.request.pages.is_empty() {
            None
        } else {
            let pages: Vec<String> = self.request.pages.iter().map(u32::to_string).collect();
            Some(pages.join(","))
        }
    }

    fn pdfium(&self) -> Result<(), Failure> {
        let mut args = vec![
            self.input(),
            self.out("out-%d.png"),
            self.request.scale.to_string(),
        ];
        if let Some(pages) = self.page_list() {
            args.extend(["--pages".to_string(), pages]);
        }
        if let Some(password) = &self.request.password {
            args.extend(["--password".to_string(), password.clone()]);
        }
        if !self.request.annotations {
            args.push("--no-annotations".to_string());
        }
        let report = self.output("/opt/bin/pdfium", &args, Limit::Data)?;
        let mut failed_pages = self.failed_pages.borrow_mut();
        for line in report.lines() {
            let failure = line
                .strip_prefix("page ")
                .and_then(|rest| rest.split_once(' '))
                .and_then(|(number, message)| Some((number.parse().ok()?, message)));
            if let Some((number, message)) = failure {
                failed_pages.insert(number, Failure::new(FailureKind::Backend, message));
            }
        }
        Ok(())
    }

    fn mupdf(&self) -> Result<(), Failure> {
        let mut args = vec![
            "draw".to_string(),
            "-q".to_string(),
            "-r".to_string(),
            self.dpi(),
        ];
        if let Some(password) = &self.request.password {
            args.extend(["-p".to_string(), password.clone()]);
        }
        args.extend(["-o".to_string(), self.out("out-%d.png"), self.input()]);
        args.extend(self.page_list());
        self.exec("/opt/bin/mutool", &args, Limit::AddressSpace)
    }

    fn poppler(&self) -> Result<(), Failure> {
        let mut common = vec!["-r".to_string(), self.dpi(), "-png".to_string()];
        if !self.request.annotations {
            common.push("-hide-annotations".to_string());
        }
        if let Some(password) = &self.request.password {
            common.extend([
                "-opw".to_string(),
                password.clone(),
                "-upw".to_string(),
                password.clone(),
            ]);
        }
        if self.request.pages.is_empty() {
            let mut args = common;
            args.extend([self.input(), self.out("out")]);
            return self.exec("/opt/bin/pdftoppm", &args, Limit::AddressSpace);
        }
        self.each_page(|page| {
            let mut args = common.clone();
            args.extend([
                "-f".to_string(),
                page.to_string(),
                "-l".to_string(),
                page.to_string(),
                self.input(),
                self.out("out"),
            ]);
            self.exec("/opt/bin/pdftoppm", &args, Limit::AddressSpace)
        })
    }

    fn ghostscript(&self) -> Result<(), Failure> {
        let mut common = vec![
            "-dNOPAUSE".to_string(),
            "-dBATCH".to_string(),
            "-dSAFER".to_string(),
            "-dQUIET".to_string(),
            "-sDEVICE=png16m".to_string(),
            "-dGraphicsAlphaBits=4".to_string(),
            "-dTextAlphaBits=4".to_string(),
            format!("-r{}", self.dpi()),
        ];
        if let Some(password) = &self.request.password {
            common.push(format!("-sPDFPassword={password}"));
        }
        if !self.request.annotations {
            common.push("-dShowAnnots=false".to_string());
        }
        if self.request.pages.is_empty() {
            let mut args = common;
            args.extend([
                format!("-sOutputFile={}", self.out("out-%d.png")),
                self.input(),
            ]);
            return self.exec("/opt/bin/gs", &args, Limit::AddressSpace);
        }
        self.each_page(|page| {
            let mut args = common.clone();
            args.extend([
                format!("-dFirstPage={page}"),
                format!("-dLastPage={page}"),
                format!("-sOutputFile={}", self.out(&format!("out-{page}.png"))),
                self.input(),
            ]);
            self.exec("/opt/bin/gs", &args, Limit::AddressSpace)
        })
    }

    fn pdfbox(&self) -> Result<(), Failure> {
        let mut common = vec![
            "-Xmx2g".to_string(),
            "-cp".to_string(),
            "/opt/pdfbox/*".to_string(),
            "org.apache.pdfbox.tools.PDFBox".to_string(),
            "render".to_string(),
            "-format=png".to_string(),
            format!("-i={}", self.input()),
            format!("-dpi={}", self.dpi()),
            format!("-prefix={}", self.out("out")),
        ];
        if let Some(password) = &self.request.password {
            common.push(format!("-password={password}"));
        }
        if self.request.pages.is_empty() {
            return self.exec("java", &common, Limit::None);
        }
        self.each_page(|page| {
            let mut args = common.clone();
            args.push(format!("-page={page}"));
            self.exec("java", &args, Limit::None)
        })
    }

    fn pdfjs(&self) -> Result<(), Failure> {
        let mut args = vec![
            "--max-old-space-size=4096".to_string(),
            "/opt/pdfjs/pdfjs_render.mjs".to_string(),
            self.input(),
            self.dir.to_string_lossy().into_owned(),
            self.request.scale.to_string(),
        ];
        if let Some(pages) = self.page_list() {
            args.extend(["--pages".to_string(), pages]);
        }
        if let Some(password) = &self.request.password {
            args.extend(["--password".to_string(), password.clone()]);
        }
        if !self.request.annotations {
            args.push("--no-annotations".to_string());
        }
        self.exec_in("node", &args, Limit::None, Path::new("/opt/pdfjs"))
    }

    fn serenity(&self) -> Result<(), Failure> {
        let mut common = vec![];
        if let Some(password) = &self.request.password {
            common.extend(["--password".to_string(), password.clone()]);
        }
        let pages: Box<dyn Iterator<Item = u32>> = if self.request.pages.is_empty() {
            let mut args = common.clone();
            args.extend(["--json".to_string(), self.input()]);
            let json = self.output("/opt/bin/serenity-pdf", &args, Limit::AddressSpace)?;
            let count = page_count_from_json(&json).ok_or_else(|| {
                Failure::new(FailureKind::Backend, "couldn't read the page count")
            })?;
            Box::new(1..=count)
        } else {
            Box::new(self.request.pages.clone().into_iter())
        };

        for page in pages {
            let mut args = common.clone();
            args.extend([
                "--page".to_string(),
                page.to_string(),
                "--scale".to_string(),
                self.request.scale.to_string(),
                "--render".to_string(),
                self.out(&format!("out-{page}.png")),
                self.input(),
            ]);
            if let Err(failure) = self.exec("/opt/bin/serenity-pdf", &args, Limit::AddressSpace) {
                if failure.kind == FailureKind::Timeout {
                    return Err(failure);
                }
                self.failed_pages.borrow_mut().insert(page, failure);
            }
        }
        Ok(())
    }

    fn each_page(&self, mut f: impl FnMut(u32) -> Result<(), Failure>) -> Result<(), Failure> {
        for &page in &self.request.pages {
            if let Err(failure) = f(page) {
                if failure.kind == FailureKind::Timeout {
                    return Err(failure);
                }
                self.failed_pages.borrow_mut().insert(page, failure);
            }
        }
        Ok(())
    }

    fn rendered_pages(&self) -> BTreeMap<u32, PathBuf> {
        let mut pages = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(self.dir) else {
            return pages;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(number) = name.to_str().and_then(page_number) else {
                continue;
            };
            if self.request.pages.is_empty() || self.request.pages.contains(&number) {
                pages.insert(number, entry.path());
            }
        }
        pages
    }

    fn exec(&self, program: &str, args: &[String], limit: Limit) -> Result<(), Failure> {
        self.exec_in(program, args, limit, self.dir)
    }

    fn exec_in(
        &self,
        program: &str,
        args: &[String],
        limit: Limit,
        cwd: &Path,
    ) -> Result<(), Failure> {
        let mut command = limited(program, args, limit);
        command.current_dir(cwd).stdout(Stdio::null());
        self.wait(command).map(|_| ())
    }

    fn output(&self, program: &str, args: &[String], limit: Limit) -> Result<String, Failure> {
        let mut command = limited(program, args, limit);
        command.current_dir(self.dir).stdout(Stdio::piped());
        self.wait(command)
    }

    fn wait(&self, mut command: Command) -> Result<String, Failure> {
        command
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = command
            .spawn()
            .map_err(|e| Failure::new(FailureKind::Internal, format!("couldn't start: {e}")))?;
        let pid = child.id();
        let stdout = child
            .stdout
            .take()
            .map(|s| thread::spawn(move || read_tail(s, CAPTURE_LIMIT)));
        let stderr = child
            .stderr
            .take()
            .map(|s| thread::spawn(move || read_tail(s, STDERR_LIMIT * 4)));
        let kill_group = |child: &mut std::process::Child| {
            let _ = Command::new("kill")
                .args(["-KILL", &format!("-{pid}")])
                .stderr(Stdio::null())
                .status();
            let _ = child.kill();
        };

        let status = loop {
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                kill_group(&mut child);
                let grace = Instant::now() + KILL_GRACE;
                while matches!(child.try_wait(), Ok(None)) && Instant::now() < grace {
                    thread::sleep(POLL_INTERVAL);
                }
                return Err(Failure::new(FailureKind::Timeout, "the render timed out"));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => {
                    kill_group(&mut child);
                    return Err(Failure::new(FailureKind::Internal, e.to_string()));
                }
            }
            thread::sleep(POLL_INTERVAL);
        };
        kill_group(&mut child);

        let stdout = stdout.and_then(|t| t.join().ok()).unwrap_or_default();
        let stderr = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
        if status.success() {
            let mut collected = self.stderr.borrow_mut();
            collected.extend_from_slice(&stderr);
            let excess = collected.len().saturating_sub(STDERR_LIMIT * 4);
            collected.drain(..excess);
            return Ok(String::from_utf8_lossy(&stdout).into_owned());
        }
        let stderr = tail(&stderr);
        Err(match status.signal() {
            Some(signal) => Failure::new(
                FailureKind::Crashed,
                format!("killed by signal {signal}{}", prefixed(&stderr)),
            ),
            None if stderr.is_empty() => Failure::new(
                FailureKind::Backend,
                format!("exited with {}", status.code().unwrap_or(-1)),
            ),
            None => Failure::new(FailureKind::Backend, stderr),
        })
    }
}

#[derive(Clone, Copy)]
enum Limit {
    AddressSpace,
    Data,
    None,
}

fn limited(program: &str, args: &[String], limit: Limit) -> Command {
    let mut command = Command::new("sh");
    command
        .args(["-c", OOM_WRAPPER, "sh", "prlimit"])
        .arg(format!("--fsize={PAGE_LIMIT}"));
    match limit {
        Limit::AddressSpace => {
            command.arg(format!("--as={}", memory_limit()));
        }
        Limit::Data => {
            command.arg(format!("--data={}", memory_limit()));
        }
        Limit::None => {}
    }
    command.arg("--").arg(program).args(args);
    command
}

fn memory_limit() -> u64 {
    memory_limit_mb() << 20
}

fn memory_limit_mb() -> u64 {
    std::env::var("SITRO_JOB_MEMORY_MB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(4096)
        .clamp(256, 1 << 24)
}

fn is_complete_png(png: &[u8]) -> bool {
    const IEND: &[u8] = &[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82];
    png.starts_with(b"\x89PNG\r\n\x1a\n") && png.ends_with(IEND)
}

fn read_tail(mut r: impl Read, limit: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0; 8192];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&chunk[..n]);
        if kept.len() > 2 * limit {
            kept.drain(..kept.len() - limit);
        }
    }
    if kept.len() > limit {
        kept.drain(..kept.len() - limit);
    }
    kept
}

fn tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    match text.char_indices().rev().nth(STDERR_LIMIT) {
        Some((start, _)) => format!("…{}", &text[start..]),
        None => text.to_string(),
    }
}

fn prefixed(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!(": {text}")
    }
}

fn page_number(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".png")?;
    let (prefix, digits) = stem.rsplit_once('-')?;
    if !matches!(prefix, "out" | "page")
        || digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse().ok().filter(|&n| n > 0)
}

fn page_count_from_json(json: &str) -> Option<u32> {
    let start = json.find("\"page_count\"")? + "\"page_count\"".len();
    let rest = json[start..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_numbers() {
        assert_eq!(page_number("out-1.png"), Some(1));
        assert_eq!(page_number("out-007.png"), Some(7));
        assert_eq!(page_number("page-12.png"), Some(12));
        assert_eq!(page_number("file.pdf"), None);
        assert_eq!(page_number("out-0.png"), None);
        assert_eq!(page_number("other-3.png"), None);
    }

    #[test]
    fn complete_pngs() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        assert!(!is_complete_png(&png));
        png.extend_from_slice(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]);
        assert!(is_complete_png(&png));
        assert!(!is_complete_png(&png[..png.len() - 1]));
    }

    #[test]
    fn serenity_page_count() {
        assert_eq!(
            page_count_from_json(r#"{"page_count":"12","x":1}"#),
            Some(12)
        );
        assert_eq!(page_count_from_json(r#"{ "page_count": 3 }"#), Some(3));
        assert_eq!(page_count_from_json("{}"), None);
    }
}
