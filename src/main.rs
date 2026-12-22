use sitro::{Backend, Pages, PartialRender, RENDER_INSTANCE, RenderOptions};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;
use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform,
};
use ttf_parser::{Face, OutlineBuilder};

const USAGE: &str = "\
Render PDFs with several backends and lay the results out in labeled grids, one per page.

usage: sitro <file.pdf>... [options]

options:
  -o, --out <path>         output image for a single PDF and page; a directory when there are
                           several (default: the current directory, named <file>-compare.png,
                           or <file>-p<n>.png for several pages)
  -p, --pages <list>       pages to show, e.g. 1 (default), 2-4, 1,3 or all
  -s, --scale <f>          render scale (default 2)
  -b, --backends <list>    comma-separated backends (default: every available one):
                           pdfium,mupdf,poppler,quartz,pdfjs,pdfbox,ghostscript,hayro,serenity
      --hayro <dir>        also render with the hayro checkout or worktree at <dir>, through its
                           render example (repeatable)
      --password <pw>      password of an encrypted PDF
      --no-annotations     don't render annotations and form fields
      --timeout <secs>     how long each Docker backend may take for a PDF (default 120, 0 for no limit)
      --image <label=png>  add a pre-rendered image as its own tile (single PDF and page only;
                           repeatable)
  -c, --cols <n>           tiles per row (default 5)
      --font <ttf>         font for the labels
      --versions           print the versions of the backends in the Docker image and exit
";

const FONTS: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
];
// hayro's render example always renders at this scale.
const HAYRO_SCALE: f32 = 2.0;
const LABEL_SIZE: f32 = 22.0;
const LABEL_HEIGHT: u32 = 34;
const GAP: u32 = 16;

struct Args {
    pdfs: Vec<PathBuf>,
    out: Option<PathBuf>,
    options: RenderOptions,
    backends: Vec<Backend>,
    hayro: Vec<PathBuf>,
    images: Vec<(String, PathBuf)>,
    cols: usize,
    font: Option<PathBuf>,
}

struct Tile {
    label: String,
    image: Result<Pixmap, String>,
}

struct Rendered {
    label: String,
    pages: BTreeMap<u32, Pixmap>,
    failed_pages: BTreeMap<u32, String>,
    error: Option<String>,
}

impl Rendered {
    fn from_partial(label: String, partial: PartialRender) -> Self {
        let mut pages = BTreeMap::new();
        let mut failed_pages: BTreeMap<u32, String> = partial
            .failed_pages
            .into_iter()
            .map(|(number, e)| (number, e.to_string()))
            .collect();
        for (number, png) in partial.pages {
            match Pixmap::decode_png(&png) {
                Ok(pixmap) => {
                    pages.insert(number, pixmap);
                }
                Err(e) => {
                    failed_pages.insert(number, e.to_string());
                }
            }
        }
        Self {
            label,
            pages,
            failed_pages,
            error: partial.error.map(|e| e.to_string()),
        }
    }

    fn page(&self, number: u32) -> Result<Pixmap, String> {
        self.pages.get(&number).cloned().ok_or_else(|| {
            self.failed_pages
                .get(&number)
                .or(self.error.as_ref())
                .cloned()
                .unwrap_or_else(|| format!("no page {number}"))
        })
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    let font_path = args
        .font
        .clone()
        .or_else(|| FONTS.iter().map(PathBuf::from).find(|p| p.is_file()));
    let font_data = font_path.as_ref().and_then(|p| std::fs::read(p).ok());
    let font = font_data
        .as_deref()
        .and_then(|data| Face::parse(data, 0).ok());
    if font.is_none() {
        eprintln!("no usable label font; tiles will be unlabeled (use --font)");
    }

    let mut failed = false;
    for pdf_path in &args.pdfs {
        let pdf = match std::fs::read(pdf_path) {
            Ok(pdf) => pdf,
            Err(e) => {
                eprintln!("can't read {}: {e}", pdf_path.display());
                failed = true;
                continue;
            }
        };

        let mut renders: Vec<Rendered> = args
            .hayro
            .iter()
            .map(|dir| render_hayro(dir, pdf_path, args.options.scale))
            .collect();
        let backends: Vec<Rendered> = std::thread::scope(|scope| {
            let handles: Vec<_> = args
                .backends
                .iter()
                .map(|&backend| {
                    let (pdf, options) = (&pdf, &args.options);
                    scope.spawn(move || {
                        let partial = RENDER_INSTANCE.render_partial(backend, pdf, options);
                        Rendered::from_partial(backend.to_string(), partial)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        renders.extend(backends);
        if renders.iter().all(|r| r.pages.is_empty()) {
            failed = true;
        }

        for render in &renders {
            let first_line = |e: &str| e.lines().next().unwrap_or("").to_string();
            if let Some(e) = &render.error {
                eprintln!(
                    "{}: {}: {}",
                    pdf_path.display(),
                    render.label,
                    first_line(e)
                );
            }
            for (number, e) in &render.failed_pages {
                eprintln!(
                    "{}: {}: page {number}: {}",
                    pdf_path.display(),
                    render.label,
                    first_line(e)
                );
            }
        }

        let pages: Vec<u32> = match &args.options.pages {
            Pages::Only(pages) => pages.clone(),
            _ => {
                let max = renders
                    .iter()
                    .filter_map(|r| r.pages.keys().next_back().copied())
                    .max()
                    .unwrap_or(1);
                (1..=max).collect()
            }
        };

        for &page in &pages {
            let mut tiles: Vec<Tile> = args
                .images
                .iter()
                .map(|(label, path)| Tile {
                    label: label.clone(),
                    image: Pixmap::load_png(path)
                        .map_err(|e| format!("can't load {}: {e}", path.display())),
                })
                .collect();
            tiles.extend(renders.iter().map(|r| Tile {
                label: r.label.clone(),
                image: r.page(page),
            }));

            let out = output_path(&args, pdf_path, page, pages.len());
            let grid = match compose(&tiles, args.cols, font.as_ref()) {
                Some(grid) => grid,
                None => {
                    eprintln!(
                        "{}: page {page} is too large for a grid",
                        pdf_path.display()
                    );
                    failed = true;
                    continue;
                }
            };
            if let Err(e) = grid.save_png(&out) {
                eprintln!("can't write {}: {e}", out.display());
                failed = true;
                continue;
            }
            println!("{}", out.display());
        }
    }

    let order: Vec<String> = args
        .images
        .iter()
        .map(|(label, _)| label.clone())
        .chain(args.hayro.iter().map(|dir| hayro_label(dir)))
        .chain(args.backends.iter().map(Backend::to_string))
        .collect();
    println!("order: {}", order.join(", "));

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn output_path(args: &Args, pdf: &Path, page: u32, pages: usize) -> PathBuf {
    let stem = pdf
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".to_string());
    let single = args.pdfs.len() == 1 && pages == 1;
    let name = if pages == 1 {
        format!("{stem}-compare.png")
    } else {
        format!("{stem}-p{page}.png")
    };
    match &args.out {
        Some(out) if single => out.clone(),
        Some(dir) => {
            let _ = std::fs::create_dir_all(dir);
            dir.join(name)
        }
        None => PathBuf::from(name),
    }
}

fn parse_pages(spec: &str) -> Result<Pages, String> {
    if spec == "all" {
        return Ok(Pages::All);
    }
    let bad = || format!("bad page list {spec:?}; use e.g. 1, 2-4, 1,3 or all");
    let mut pages = Vec::new();
    for part in spec.split(',') {
        let (start, end) = match part.split_once('-') {
            Some((a, b)) => (a.trim().parse::<u32>(), b.trim().parse::<u32>()),
            None => (part.trim().parse::<u32>(), part.trim().parse::<u32>()),
        };
        let (start, end) = (start.map_err(|_| bad())?, end.map_err(|_| bad())?);
        if start == 0 || end < start {
            return Err(bad());
        }
        pages.extend(start..=end);
    }
    Ok(Pages::Only(pages))
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut pdfs = Vec::new();
    let mut out = None;
    let mut options = RenderOptions::default()
        .with_scale(2.0)
        .with_pages(Pages::only([1]));
    let mut backends = None;
    let mut hayro = Vec::new();
    let mut images = Vec::new();
    let mut cols = 5;
    let mut font = None;
    let mut versions = false;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-o" | "--out" => out = Some(PathBuf::from(value(&arg)?)),
            "-p" | "--page" | "--pages" => options.pages = parse_pages(&value(&arg)?)?,
            "-s" | "--scale" => {
                options.scale = value(&arg)?
                    .parse()
                    .ok()
                    .filter(|&s: &f32| s > 0.0)
                    .ok_or("--scale must be a positive number")?
            }
            "-b" | "--backends" => {
                backends = Some(
                    value(&arg)?
                        .split(',')
                        .map(|name| name.trim().parse::<Backend>().map_err(|e| e.to_string()))
                        .collect::<Result<Vec<_>, _>>()?,
                )
            }
            "--hayro" => hayro.push(PathBuf::from(value(&arg)?)),
            "--password" => options.password = Some(value(&arg)?),
            "--no-annotations" => options.annotations = false,
            "--timeout" => {
                let secs: u64 = value(&arg)?
                    .parse()
                    .map_err(|_| "--timeout must be a whole number of seconds")?;
                options.timeout = (secs > 0).then(|| Duration::from_secs(secs));
            }
            "--image" => {
                let v = value(&arg)?;
                let (label, path) = v.split_once('=').ok_or("--image takes label=path.png")?;
                images.push((label.to_string(), PathBuf::from(path)));
            }
            "-c" | "--cols" => {
                cols = value(&arg)?
                    .parse()
                    .ok()
                    .filter(|&c| c >= 1)
                    .ok_or("--cols must be a number from 1")?
            }
            "--font" => font = Some(PathBuf::from(value(&arg)?)),
            "--versions" => versions = true,
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => pdfs.push(PathBuf::from(arg)),
        }
    }

    if versions {
        return match RENDER_INSTANCE.versions() {
            Ok(text) => {
                print!("{text}");
                Ok(None)
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        };
    }
    if pdfs.is_empty() {
        return Err("missing the PDF to render".into());
    }
    let single_page = matches!(&options.pages, Pages::Only(p) if p.len() == 1);
    if !images.is_empty() && (pdfs.len() > 1 || !single_page) {
        return Err("--image needs a single PDF and a single page".into());
    }
    let backends = match backends {
        Some(backends) => backends,
        None => {
            let available: Vec<Backend> = Backend::ALL
                .iter()
                .copied()
                .filter(|&b| RENDER_INSTANCE.is_available(b))
                .collect();
            if !available.iter().any(|b| !b.is_native()) {
                eprintln!("Docker isn't available, so only native backends are used");
            }
            available
        }
    };

    Ok(Some(Args {
        pdfs,
        out,
        options,
        backends,
        hayro,
        images,
        cols,
        font,
    }))
}

// Going through hayro's own render example keeps any branch or worktree usable, whatever its API.
fn render_hayro(dir: &Path, pdf: &Path, scale: f32) -> Rendered {
    let label = hayro_label(dir);
    let failed = |error: String| Rendered {
        label: label.clone(),
        pages: BTreeMap::new(),
        failed_pages: BTreeMap::new(),
        error: Some(error),
    };
    let pdf = match std::fs::canonicalize(pdf) {
        Ok(pdf) => pdf,
        Err(e) => return failed(e.to_string()),
    };
    let out = std::env::temp_dir().join(format!("sitro-hayro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let output = Command::new("cargo")
        .args([
            "run",
            "--release",
            "-q",
            "-p",
            "hayro",
            "--example",
            "render",
            "--",
        ])
        .arg(&pdf)
        .arg(&out)
        .current_dir(dir)
        .output();
    let result = match output {
        Err(e) => failed(format!("can't run cargo: {e}")),
        Ok(o) if !o.status.success() => failed(String::from_utf8_lossy(&o.stderr).into_owned()),
        Ok(_) => {
            let pages: BTreeMap<u32, Pixmap> = (1..)
                .map_while(|n| {
                    Pixmap::load_png(out.join(format!("rendered_{}.png", n - 1)))
                        .ok()
                        .map(|p| (n, rescale(p, scale / HAYRO_SCALE)))
                })
                .collect();
            if pages.is_empty() {
                failed("hayro wrote no pages".into())
            } else {
                Rendered {
                    label: label.clone(),
                    pages,
                    failed_pages: BTreeMap::new(),
                    error: None,
                }
            }
        }
    };
    let _ = std::fs::remove_dir_all(&out);
    result
}

fn rescale(pixmap: Pixmap, factor: f32) -> Pixmap {
    if (factor - 1.0).abs() < f32::EPSILON {
        return pixmap;
    }
    let w = ((pixmap.width() as f32 * factor).round() as u32).max(1);
    let h = ((pixmap.height() as f32 * factor).round() as u32).max(1);
    let Some(mut scaled) = Pixmap::new(w, h) else {
        return pixmap;
    };
    let paint = PixmapPaint {
        quality: FilterQuality::Bicubic,
        ..PixmapPaint::default()
    };
    scaled.draw_pixmap(
        0,
        0,
        pixmap.as_ref(),
        &paint,
        Transform::from_scale(factor, factor),
        None,
    );
    scaled
}

fn hayro_label(dir: &Path) -> String {
    let branch = Command::new("git")
        .args(["branch", "--show-current"])
        .current_dir(dir)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|b| !b.is_empty());
    match branch {
        Some(branch) => format!("hayro ({branch})"),
        None => "hayro (checkout)".to_string(),
    }
}

fn compose(tiles: &[Tile], cols: usize, font: Option<&Face>) -> Option<Pixmap> {
    let cols = cols.min(tiles.len()).max(1);
    let rows = tiles.len().div_ceil(cols).max(1);
    let (fallback_w, fallback_h) = (400, 300);
    let cell_w = tiles
        .iter()
        .filter_map(|t| t.image.as_ref().ok().map(|p| p.width()))
        .max()
        .unwrap_or(fallback_w);
    let cell_h = tiles
        .iter()
        .filter_map(|t| t.image.as_ref().ok().map(|p| p.height()))
        .max()
        .unwrap_or(fallback_h);

    let width = (cell_w.checked_add(GAP)?)
        .checked_mul(cols.try_into().ok()?)?
        .checked_add(GAP)?;
    let height = (cell_h.checked_add(LABEL_HEIGHT + GAP)?)
        .checked_mul(rows.try_into().ok()?)?
        .checked_add(GAP)?;
    let mut canvas = Pixmap::new(width, height)?;
    canvas.fill(Color::from_rgba8(160, 160, 160, 255));

    for (i, tile) in tiles.iter().enumerate() {
        let x = GAP + (i % cols) as u32 * (cell_w + GAP);
        let y = GAP + (i / cols) as u32 * (cell_h + LABEL_HEIGHT + GAP);
        fill(&mut canvas, x, y, cell_w, LABEL_HEIGHT, (40, 40, 40));
        match &tile.image {
            Ok(image) => {
                canvas.draw_pixmap(
                    x as i32,
                    (y + LABEL_HEIGHT) as i32,
                    image.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
                draw_text(&mut canvas, font, &tile.label, x + 10, y, (255, 255, 255));
            }
            Err(_) => {
                fill(
                    &mut canvas,
                    x,
                    y + LABEL_HEIGHT,
                    cell_w,
                    cell_h,
                    (90, 30, 30),
                );
                draw_text(
                    &mut canvas,
                    font,
                    &format!("{}: failed", tile.label),
                    x + 10,
                    y,
                    (255, 120, 120),
                );
            }
        }
    }
    Some(canvas)
}

fn fill(canvas: &mut Pixmap, x: u32, y: u32, w: u32, h: u32, (r, g, b): (u8, u8, u8)) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, 255);
    if let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) {
        canvas.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

fn draw_text(
    canvas: &mut Pixmap,
    font: Option<&Face>,
    text: &str,
    x: u32,
    y: u32,
    (r, g, b): (u8, u8, u8),
) {
    let Some(font) = font else { return };
    let scale = LABEL_SIZE / font.units_per_em() as f32;
    let ascent = font.ascender() as f32 * scale;
    let descent = font.descender() as f32 * scale;
    let baseline = y as f32 + (LABEL_HEIGHT as f32 + ascent + descent) / 2.0;

    let mut outline = Outline {
        builder: PathBuilder::new(),
        x: x as f32,
        y: baseline,
        scale,
    };
    for c in text.chars() {
        let Some(id) = font.glyph_index(c) else {
            continue;
        };
        font.outline_glyph(id, &mut outline);
        outline.x += font.glyph_hor_advance(id).unwrap_or(0) as f32 * scale;
    }
    let Some(path) = outline.builder.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, 255);
    paint.anti_alias = true;
    canvas.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

struct Outline {
    builder: PathBuilder,
    x: f32,
    y: f32,
    scale: f32,
}

impl Outline {
    fn map(&self, x: f32, y: f32) -> (f32, f32) {
        (self.x + x * self.scale, self.y - y * self.scale)
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.map(x, y);
        self.builder.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.map(x, y);
        self.builder.line_to(x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x1, y1) = self.map(x1, y1);
        let (x, y) = self.map(x, y);
        self.builder.quad_to(x1, y1, x, y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (x1, y1) = self.map(x1, y1);
        let (x2, y2) = self.map(x2, y2);
        let (x, y) = self.map(x, y);
        self.builder.cubic_to(x1, y1, x2, y2, x, y);
    }

    fn close(&mut self) {
        self.builder.close();
    }
}
