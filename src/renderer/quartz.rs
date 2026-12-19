#![allow(unsafe_code)]

use crate::renderer::{PartialRender, RenderedPage, page_numbers};
use crate::{RenderError, RenderOptions};
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use core_graphics::base::kCGBitmapByteOrderDefault;
use core_graphics::color_space::CGColorSpace;
use core_graphics::context::CGContext;
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use core_graphics::image::CGImageAlphaInfo;
use foreign_types::ForeignType;
use objc2::{AnyThread, rc::autoreleasepool};
use objc2_core_graphics::CGContext as ObjcCGContext;
use objc2_foundation::{NSData, NSString};
use objc2_pdf_kit::{PDFDisplayBox, PDFDocument, PDFPage};
use std::ffi::c_void;
use std::ptr;

const MAX_PIXELS: usize = 1 << 28;

#[repr(C)]
struct __CFMutableData(c_void);
type CFMutableDataRef = *mut __CFMutableData;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> CFMutableDataRef;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        type_: *const c_void,
        count: usize,
        options: *const c_void,
    ) -> *mut c_void;
    fn CGImageDestinationAddImage(
        dest: *mut c_void,
        image: *const c_void,
        properties: *const c_void,
    );
    fn CGImageDestinationFinalize(dest: *mut c_void) -> bool;
}

pub(crate) fn render(buf: &[u8], options: &RenderOptions) -> PartialRender {
    autoreleasepool(|_| {
        let data = unsafe { NSData::dataWithBytes_length(buf.as_ptr().cast(), buf.len()) };
        let Some(document) = (unsafe { PDFDocument::initWithData(PDFDocument::alloc(), &data) })
        else {
            return PartialRender::failed(RenderError::Failed("couldn't open the document".into()));
        };
        if unsafe { document.isLocked() } {
            let password = NSString::from_str(options.password.as_deref().unwrap_or(""));
            if !unsafe { document.unlockWithPassword(&password) } {
                return PartialRender::failed(RenderError::Failed("wrong password".into()));
            }
        }

        let page_count = unsafe { document.pageCount() };
        let mut result = PartialRender::default();
        for number in page_numbers(&options.pages, page_count) {
            let index = number as usize - 1;
            let page = if index < page_count {
                unsafe { document.pageAtIndex(index) }
            } else {
                None
            };
            let rendered = match page {
                Some(page) => render_page(&page, options),
                None => Err("the page doesn't exist".to_string()),
            };
            match rendered {
                Ok(png) => result.pages.push((number, png)),
                Err(e) => result.failed_pages.push((number, RenderError::Failed(e))),
            }
        }
        result
    })
}

fn render_page(page: &PDFPage, options: &RenderOptions) -> Result<RenderedPage, String> {
    let scale = options.scale;
    let crop_box = unsafe { page.boundsForBox(PDFDisplayBox::CropBox) };
    let rotation = unsafe { page.rotation() };
    let (width, height) =
        if rotation == 90 || rotation == 270 || rotation == -90 || rotation == -270 {
            (crop_box.size.height, crop_box.size.width)
        } else {
            (crop_box.size.width, crop_box.size.height)
        };

    let scaled_width = (width * scale as f64).ceil() as usize;
    let scaled_height = (height * scale as f64).ceil() as usize;

    if scaled_width == 0 || scaled_height == 0 {
        return Err("invalid page dimensions".to_string());
    }
    if scaled_width.saturating_mul(scaled_height) > MAX_PIXELS {
        return Err(format!(
            "{scaled_width}×{scaled_height} pixels are too many to render"
        ));
    }

    let color_space = CGColorSpace::create_device_rgb();
    let bytes_per_row = scaled_width * 4;

    let context = CGContext::create_bitmap_context(
        None,
        scaled_width,
        scaled_height,
        8,
        bytes_per_row,
        &color_space,
        kCGBitmapByteOrderDefault | CGImageAlphaInfo::CGImageAlphaPremultipliedLast as u32,
    );

    context.set_rgb_fill_color(1.0, 1.0, 1.0, 1.0);
    context.fill_rect(CGRect::new(
        &CGPoint::new(0.0, 0.0),
        &CGSize::new(scaled_width as f64, scaled_height as f64),
    ));

    context.scale(scale as f64, scale as f64);

    // PDFKit draws annotations, which CGContextDrawPDFPage omits.
    unsafe {
        page.setDisplaysAnnotations(options.annotations);
        page.drawWithBox_toContext(
            PDFDisplayBox::CropBox,
            &*(context.as_ptr() as *const ObjcCGContext),
        );
    }

    let image = context
        .create_image()
        .ok_or_else(|| "Failed to create image from context".to_string())?;

    encode_png(&image)
}

fn encode_png(image: &core_graphics::image::CGImage) -> Result<Vec<u8>, String> {
    let data = unsafe { CFDataCreateMutable(ptr::null(), 0) };
    if data.is_null() {
        return Err("Failed to create mutable data".to_string());
    }

    let png_type = CFString::new("public.png");

    let dest = unsafe {
        CGImageDestinationCreateWithData(
            data,
            png_type.as_CFTypeRef() as *const c_void,
            1,
            ptr::null(),
        )
    };

    if dest.is_null() {
        unsafe { CFRelease(data as *const c_void) };
        return Err("Failed to create image destination".to_string());
    }

    unsafe {
        CGImageDestinationAddImage(dest, image.as_ptr() as *const c_void, ptr::null());
    }

    let success = unsafe { CGImageDestinationFinalize(dest) };

    unsafe { CFRelease(dest as *const c_void) };

    if !success {
        unsafe { CFRelease(data as *const c_void) };
        return Err("Failed to finalize PNG encoding".to_string());
    }

    let length = unsafe { CFDataGetLength(data as *const c_void) } as usize;
    let bytes_ptr = unsafe { CFDataGetBytePtr(data as *const c_void) };

    if bytes_ptr.is_null() || length == 0 {
        unsafe { CFRelease(data as *const c_void) };
        return Err("PNG data is empty".to_string());
    }

    let result = unsafe { std::slice::from_raw_parts(bytes_ptr, length).to_vec() };

    unsafe { CFRelease(data as *const c_void) };

    Ok(result)
}
