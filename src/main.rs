use rayon::iter::IntoParallelRefIterator;
use rayon::iter::ParallelIterator;
use sitro::{Backend, RENDER_INSTANCE, RenderOptions};
use std::path::{Path, PathBuf};
use tiny_skia::{Pixmap, PixmapPaint, Transform};
use walkdir::WalkDir;

fn main() {
    let _ = std::fs::remove_dir_all("test");

    let backends: Vec<Backend> = vec![
        Backend::Mupdf,
        Backend::Ghostscript,
        Backend::Pdfium,
        Backend::Poppler,
        #[cfg(target_os = "macos")]
        Backend::Quartz,
        Backend::Pdfjs,
        Backend::Pdfbox,
        Backend::Hayro,
        Backend::Serenity,
    ];

    let root_dir = Path::new("pdf");

    let files: Vec<_> = WalkDir::new(root_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && e.file_name().to_string_lossy().ends_with(".pdf"))
        .collect();

    let instance = &*RENDER_INSTANCE;
    let options = RenderOptions::default();

    files.par_iter().for_each(|entry| {
        let pdf_path = entry.path();
        let file = std::fs::read(pdf_path).unwrap();

        let rendered_pages: Vec<Vec<Pixmap>> = backends
            .par_iter()
            .filter_map(|&backend| {
                println!("rendering {} with {backend}", pdf_path.to_string_lossy());
                match instance.render(backend, &file, &options) {
                    Ok(pages) => pages
                        .iter()
                        .map(|png| Pixmap::decode_png(png).ok())
                        .collect(),
                    Err(e) => {
                        eprintln!("{}: {backend}: {e}", pdf_path.to_string_lossy());
                        None
                    }
                }
            })
            .collect();
        let Some(page_count) = rendered_pages.iter().map(Vec::len).min() else {
            return;
        };

        for i in 0..page_count {
            let width = rendered_pages
                .iter()
                .map(|pixmaps| pixmaps[i].width())
                .sum();
            let height = rendered_pages
                .iter()
                .map(|pixmaps| pixmaps[i].height())
                .max()
                .unwrap();

            let mut pixmap = Pixmap::new(width, height).unwrap();

            let mut cursor = 0.0;

            for pages in &rendered_pages {
                let cur_pixmap = pages[i].as_ref();
                pixmap.draw_pixmap(
                    0,
                    0,
                    cur_pixmap,
                    &PixmapPaint::default(),
                    Transform::from_translate(cursor, 0.0),
                    None,
                );

                cursor += cur_pixmap.width() as f32;
            }

            let mut dir = PathBuf::from("test");
            dir.push(
                pdf_path
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap(),
            );
            let mut path = dir.clone();
            path.push(format!(
                "{}-{}.png",
                pdf_path.file_stem().unwrap().to_str().unwrap(),
                i
            ));
            let _ = std::fs::create_dir_all(dir);
            pixmap.save_png(&path).unwrap();
        }
    });
}
