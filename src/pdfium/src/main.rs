use image::ImageFormat;
use pdfium_render::prelude::{PdfRenderConfig, Pdfium};
use std::io::Cursor;
use std::process::ExitCode;

struct Args {
    input: String,
    output: String,
    scale: f32,
    pages: Option<Vec<u32>>,
    password: Option<String>,
    annotations: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let input = it.next().ok_or("input path missing")?;
    let output = it.next().ok_or("output path missing")?;
    let scale = it
        .next()
        .unwrap_or_else(|| "1".to_string())
        .parse::<f32>()
        .map_err(|_| "invalid scale")?;
    let mut args = Args {
        input,
        output,
        scale,
        pages: None,
        password: None,
        annotations: true,
    };
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--pages" => {
                let list = it.next().ok_or("--pages needs a value")?;
                let pages = list
                    .split(',')
                    .map(|p| p.parse::<u32>().ok().filter(|&p| p > 0))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("invalid page list")?;
                args.pages = Some(pages);
            }
            "--password" => args.password = Some(it.next().ok_or("--password needs a value")?),
            "--no-annotations" => args.annotations = false,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let pdfium =
        Pdfium::new(Pdfium::bind_to_system_library().map_err(|_| "failed to link to pdfium")?);
    let file = std::fs::read(&args.input).map_err(|_| "couldn't read input file")?;
    let document = pdfium
        .load_pdf_from_byte_slice(&file, args.password.as_deref())
        .map_err(|e| format!("unable to load pdf document: {e}"))?;

    let pages = document.pages();
    let numbers: Vec<u32> = match &args.pages {
        Some(pages) => pages.clone(),
        None => (1..=pages.len() as u32).collect(),
    };
    let config = PdfRenderConfig::new()
        .scale_page_by_factor(args.scale)
        .render_annotations(args.annotations)
        .render_form_data(args.annotations);

    for number in numbers {
        let render = || -> Result<(), String> {
            let page = pages.get((number - 1) as _).map_err(|e| e.to_string())?;
            let bitmap = page
                .render_with_config(&config)
                .map_err(|e| e.to_string())?;
            let image = bitmap.as_image().map_err(|e| e.to_string())?;
            let mut png = Cursor::new(vec![]);
            image
                .write_to(&mut png, ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            let path = args.output.replace("%d", &number.to_string());
            std::fs::write(path, png.into_inner()).map_err(|e| e.to_string())
        };
        if let Err(e) = render() {
            println!("page {number} {}", e.replace('\n', " "));
        }
    }
    Ok(())
}
