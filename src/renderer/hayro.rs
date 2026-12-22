use super::{PartialRender, page_numbers};
use crate::{RenderError, RenderOptions};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::AlphaColor;
use hayro::{RenderCache, RenderSettings};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

pub(crate) fn render(pdf: &[u8], options: &RenderOptions) -> PartialRender {
    let password = options.password.as_deref().unwrap_or("");
    let document = match catch_unwind(|| Pdf::new_with_password(Arc::new(pdf.to_vec()), password)) {
        Ok(Ok(document)) => document,
        Ok(Err(e)) => return PartialRender::failed(RenderError::Failed(format!("{e:?}"))),
        Err(_) => return PartialRender::failed(RenderError::Crashed("hayro panicked".into())),
    };

    let pages = document.pages();
    let settings = InterpreterSettings {
        render_annotations: options.annotations,
        ..InterpreterSettings::default()
    };
    let render_settings = RenderSettings {
        x_scale: options.scale,
        y_scale: options.scale,
        bg_color: AlphaColor::WHITE,
    };
    let cache = RenderCache::new();

    let mut result = PartialRender::default();
    for number in page_numbers(&options.pages, pages.len()) {
        let Some(page) = pages.get(number as usize - 1) else {
            result
                .failed_pages
                .push((number, RenderError::Failed("the page doesn't exist".into())));
            continue;
        };
        let rendered = catch_unwind(AssertUnwindSafe(|| {
            hayro::render(page, &cache, &settings, &render_settings).into_png()
        }));
        match rendered {
            Ok(Ok(png)) => result.pages.push((number, png)),
            Ok(Err(e)) => result
                .failed_pages
                .push((number, RenderError::Failed(format!("{e:?}")))),
            Err(_) => result
                .failed_pages
                .push((number, RenderError::Crashed("hayro panicked".into()))),
        }
    }
    result
}
