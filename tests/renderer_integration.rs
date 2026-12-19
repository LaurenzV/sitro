//! Integration tests for PDF renderers.
//!
//! Tests that need Docker are skipped when it isn't available, unless `SITRO_REQUIRE_DOCKER`
//! is set.

use sitro::{Backend, Pages, RENDER_INSTANCE, RenderError, RenderOptions, Renderer};
use std::time::Duration;

const FONT_PDF: &[u8] = include_bytes!("../assets/font_cid_1.pdf");
const THREE_PAGES: &[u8] = include_bytes!("../assets/three_pages.pdf");
const CROP_BOX: &[u8] = include_bytes!("../assets/cropbox.pdf");
const ENCRYPTED: &[u8] = include_bytes!("../assets/encrypted.pdf");
const FORM_FIELD: &[u8] = include_bytes!("../assets/form_field.pdf");

fn available(backend: Backend) -> bool {
    if RENDER_INSTANCE.is_available(backend) {
        return true;
    }
    if !backend.is_native() && std::env::var_os("SITRO_REQUIRE_DOCKER").is_some() {
        panic!("Docker is required but unavailable");
    }
    eprintln!("skipping {backend}: not available here");
    false
}

fn backends() -> Vec<Backend> {
    Backend::ALL
        .iter()
        .copied()
        .filter(|&b| available(b))
        .collect()
}

fn size(png: &[u8]) -> (u32, u32) {
    assert!(png.starts_with(b"\x89PNG"), "not a PNG");
    let be = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (be(16), be(20))
}

fn test_backend(backend: Backend) {
    if !available(backend) {
        return;
    }
    let pages = RENDER_INSTANCE
        .render(backend, FONT_PDF, &RenderOptions::default())
        .unwrap_or_else(|e| panic!("{backend} failed: {e}"));
    assert!(!pages.is_empty(), "{backend} returned no pages");
    for page in &pages {
        size(page);
    }
}

#[test]
fn test_hayro() {
    test_backend(Backend::Hayro);
}

#[test]
fn test_quartz() {
    test_backend(Backend::Quartz);
}

#[test]
fn test_pdfium() {
    test_backend(Backend::Pdfium);
}

#[test]
fn test_mupdf() {
    test_backend(Backend::Mupdf);
}

#[test]
fn test_poppler() {
    test_backend(Backend::Poppler);
}

#[test]
fn test_ghostscript() {
    test_backend(Backend::Ghostscript);
}

#[test]
fn test_pdfbox() {
    test_backend(Backend::Pdfbox);
}

#[test]
fn test_pdfjs() {
    test_backend(Backend::Pdfjs);
}

#[test]
fn test_serenity() {
    test_backend(Backend::Serenity);
}

#[test]
fn selected_pages_come_back_in_order() {
    let options = RenderOptions::default().with_pages(Pages::only([3, 1]));
    for backend in backends() {
        let partial = RENDER_INSTANCE.render_partial(backend, THREE_PAGES, &options);
        assert!(partial.error.is_none(), "{backend}: {:?}", partial.error);
        assert!(
            partial.failed_pages.is_empty(),
            "{backend}: {:?}",
            partial.failed_pages
        );
        let numbers: Vec<u32> = partial.pages.iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [3, 1], "{backend}");
    }
}

#[test]
fn every_page_is_rendered_by_default() {
    for backend in backends() {
        let pages = RENDER_INSTANCE
            .render(backend, THREE_PAGES, &RenderOptions::default())
            .unwrap_or_else(|e| panic!("{backend}: {e}"));
        assert_eq!(pages.len(), 3, "{backend}");
    }
}

#[test]
fn missing_page_is_an_error() {
    let options = RenderOptions::default().with_pages(Pages::only([1, 7]));
    for backend in backends() {
        let partial = RENDER_INSTANCE.render_partial(backend, THREE_PAGES, &options);
        assert!(partial.error.is_none(), "{backend}: {:?}", partial.error);
        let failed: Vec<u32> = partial.failed_pages.iter().map(|(n, _)| *n).collect();
        assert_eq!(failed, [7], "{backend}");
        assert!(
            RENDER_INSTANCE
                .render(backend, THREE_PAGES, &options)
                .is_err(),
            "{backend} rendered page 7"
        );
        let numbers: Vec<u32> = partial.pages.iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [1], "{backend}");
    }
}

#[test]
fn crop_box_decides_the_page_size() {
    for backend in backends() {
        if backend == Backend::Serenity {
            continue;
        }
        let pages = RENDER_INSTANCE
            .render(backend, CROP_BOX, &RenderOptions::default())
            .unwrap_or_else(|e| panic!("{backend}: {e}"));
        let (w, h) = size(&pages[0]);
        assert!(
            w.abs_diff(200) <= 1 && h.abs_diff(100) <= 1,
            "{backend}: {w}×{h}"
        );
    }
}

#[test]
fn scale_changes_the_page_size() {
    let options = RenderOptions::default()
        .with_scale(1.5)
        .with_pages(Pages::only([1]));
    for backend in backends() {
        let pages = RENDER_INSTANCE
            .render(backend, THREE_PAGES, &options)
            .unwrap_or_else(|e| panic!("{backend}: {e}"));
        let (w, h) = size(&pages[0]);
        assert!(
            w.abs_diff(150) <= 1 && h.abs_diff(75) <= 1,
            "{backend}: {w}×{h}"
        );
    }
}

#[test]
fn passwords_unlock_encrypted_documents() {
    let with = RenderOptions::default()
        .with_password("user")
        .with_pages(Pages::only([2]));
    let without = RenderOptions::default().with_pages(Pages::only([2]));
    for backend in backends() {
        RENDER_INSTANCE
            .render(backend, ENCRYPTED, &with)
            .unwrap_or_else(|e| panic!("{backend}: {e}"));
        assert!(
            RENDER_INSTANCE
                .render(backend, ENCRYPTED, &without)
                .is_err(),
            "{backend} rendered without the password"
        );
    }
}

#[test]
fn form_fields_are_rendered_with_annotations() {
    let hidden = RenderOptions::default().with_annotations(false);

    for backend in backends() {
        if matches!(backend, Backend::Mupdf | Backend::Serenity) {
            continue;
        }

        let render = |options: &RenderOptions| {
            RENDER_INSTANCE
                .render(backend, FORM_FIELD, options)
                .unwrap_or_else(|e| panic!("{backend}: {e}"))
        };

        assert_ne!(
            render(&RenderOptions::default()),
            render(&hidden),
            "{backend} doesn't draw the form field"
        );
    }
}

#[test]
fn broken_documents_fail_without_affecting_later_renders() {
    for backend in backends() {
        let result =
            RENDER_INSTANCE.render(backend, b"%PDF-1.7 garbage", &RenderOptions::default());
        assert!(result.is_err(), "{backend} rendered garbage");
        RENDER_INSTANCE
            .render(backend, THREE_PAGES, &RenderOptions::default())
            .unwrap_or_else(|e| panic!("{backend} after a broken document: {e}"));
    }
}

#[test]
fn interrupted_renders_return_only_complete_pages() {
    let options = RenderOptions::default()
        .with_scale(40.0)
        .with_timeout(Some(Duration::from_secs(1)));
    for backend in backends() {
        if backend.is_native() {
            continue;
        }
        let partial = RENDER_INSTANCE.render_partial(backend, THREE_PAGES, &options);
        for (number, png) in &partial.pages {
            assert!(
                png.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]),
                "{backend} returned an incomplete page {number}"
            );
        }
    }
}

#[test]
fn unlimited_timeouts_are_accepted() {
    let options = RenderOptions::default().with_timeout(Some(Duration::MAX));
    for backend in backends() {
        RENDER_INSTANCE
            .render(backend, FONT_PDF, &options)
            .unwrap_or_else(|e| panic!("{backend}: {e}"));
    }
}

#[test]
fn invalid_options_are_rejected() {
    let renderer = Renderer::builder().docker("/nonexistent/docker").build();
    for options in [
        RenderOptions::default().with_scale(0.0),
        RenderOptions::default().with_pages(Pages::only([])),
        RenderOptions::default().with_pages(Pages::only([0])),
        RenderOptions::default().with_password("a\0b"),
    ] {
        for &backend in Backend::ALL {
            assert!(
                matches!(
                    renderer.render(backend, FONT_PDF, &options),
                    Err(RenderError::InvalidOptions(_))
                ),
                "{backend} accepted {options:?}"
            );
        }
    }
}

#[test]
fn native_backends_work_without_docker() {
    let renderer = Renderer::builder().docker("/nonexistent/docker").build();
    assert!(matches!(
        renderer.render(Backend::Pdfium, FONT_PDF, &RenderOptions::default()),
        Err(RenderError::DockerUnavailable(_))
    ));
    assert!(!renderer.is_available(Backend::Pdfium));
    if renderer.is_available(Backend::Hayro) {
        renderer
            .render(Backend::Hayro, FONT_PDF, &RenderOptions::default())
            .unwrap();
    }
}

#[test]
fn an_image_for_another_platform_is_not_pulled_when_pulling_is_disabled() {
    if !available(Backend::Mupdf) {
        return;
    }

    let renderer = Renderer::builder()
        .platform("linux/s390x")
        .pull(false)
        .build();
    let result = renderer.render(Backend::Mupdf, FONT_PDF, &RenderOptions::default());

    assert!(
        matches!(&result, Err(RenderError::DockerUnavailable(m)) if m.contains("pulling is disabled")),
        "{result:?}"
    );
}

#[test]
fn versions_name_the_backends() {
    if !available(Backend::Mupdf) {
        return;
    }
    let versions = RENDER_INSTANCE.versions().unwrap();
    for name in [
        "pdfium",
        "mupdf",
        "poppler",
        "ghostscript",
        "pdfbox",
        "pdfjs",
        "serenity",
    ] {
        assert!(versions.contains(name), "{name} is missing from {versions}");
    }
}
