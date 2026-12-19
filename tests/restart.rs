use sitro::{Backend, RENDER_INSTANCE, RenderOptions};
use std::process::Command;
use std::sync::Mutex;

const PDF: &[u8] = include_bytes!("../assets/three_pages.pdf");

static SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn a_killed_container_is_started_again() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !docker_available() {
        return;
    }
    let options = RenderOptions::default();
    RENDER_INSTANCE
        .render(Backend::Mupdf, PDF, &options)
        .unwrap();

    for id in containers() {
        Command::new("docker").args(["kill", &id]).output().unwrap();
    }

    let after = RENDER_INSTANCE
        .render(Backend::Mupdf, PDF, &options)
        .unwrap();
    assert_eq!(after.len(), 3);
}

#[test]
fn a_killed_worker_is_replaced() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !docker_available() {
        return;
    }
    let options = RenderOptions::default();
    RENDER_INSTANCE
        .render(Backend::Pdfbox, PDF, &options)
        .unwrap();

    let script = "for p in /proc/[0-9]*; do \
        tr '\\0' ' ' < $p/cmdline 2>/dev/null | grep -q '^java ' && kill -9 ${p#/proc/}; \
        done";
    for id in containers() {
        Command::new("docker")
            .args(["exec", &id, "sh", "-c", script])
            .output()
            .unwrap();
    }

    let after = RENDER_INSTANCE
        .render(Backend::Pdfbox, PDF, &options)
        .unwrap();
    assert_eq!(after.len(), 3);
}

fn docker_available() -> bool {
    if RENDER_INSTANCE.is_available(Backend::Mupdf) {
        return true;
    }
    assert!(
        std::env::var_os("SITRO_REQUIRE_DOCKER").is_none(),
        "Docker is required but unavailable"
    );
    false
}

fn containers() -> Vec<String> {
    let filter = format!("label=sitro.pid={}", std::process::id());
    let ids = Command::new("docker")
        .args(["ps", "-q", "--filter", &filter])
        .output()
        .unwrap();
    let ids: Vec<String> = String::from_utf8(ids.stdout)
        .unwrap()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    assert!(!ids.is_empty(), "no container with {filter}");
    ids
}
