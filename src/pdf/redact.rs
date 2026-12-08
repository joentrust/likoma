use super::{render, text::TextRect};
use anyhow::{Context, Result, bail};
use pdfium_render::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Redaction {
    pub page: usize,
    pub quote: String,
    pub rects: Vec<TextRect>,
}

fn blacken_rect(rgba: &mut [u8], width: u32, height: u32, rect: &TextRect) {
    let w = width as f32;
    let h = height as f32;
    let x0 = ((rect.left * w).floor() as i32 - 1).clamp(0, width as i32) as u32;
    let x1 = ((rect.right * w).ceil() as i32 + 1).clamp(0, width as i32) as u32;
    let y0 = ((rect.top * h).floor() as i32 - 1).clamp(0, height as i32) as u32;
    let y1 = ((rect.bottom * h).ceil() as i32 + 1).clamp(0, height as i32) as u32;
    for y in y0..y1 {
        let row = (y * width) as usize * 4;
        for x in x0..x1 {
            let offset = row + x as usize * 4;
            if offset + 4 <= rgba.len() {
                rgba[offset] = 0;
                rgba[offset + 1] = 0;
                rgba[offset + 2] = 0;
                rgba[offset + 3] = 255;
            }
        }
    }
}

pub(crate) fn apply(document: &mut PdfDocument<'_>, redactions: &[Redaction]) -> Result<()> {
    let mut by_page: BTreeMap<usize, Vec<TextRect>> = BTreeMap::new();
    for redaction in redactions {
        if redaction.rects.is_empty() {
            continue;
        }
        by_page
            .entry(redaction.page)
            .or_default()
            .extend(redaction.rects.iter().copied());
    }
    for (page_index, rects) in by_page {
        let count = document.pages().len() as usize;
        if page_index >= count {
            bail!("Page {} is no longer in this PDF.", page_index + 1);
        }
        let (width_pts, height_pts, raster) = {
            let page = document.pages().get(page_index as i32)?;
            let width_pts = page.width();
            let height_pts = page.height();
            let raster = render(&page, (width_pts.value * 3.0).min(2400.0), 1.0, 2400)?;
            (width_pts, height_pts, raster)
        };
        let mut rgba = raster.bytes;
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        for rect in &rects {
            blacken_rect(&mut rgba, raster.width, raster.height, rect);
        }
        let image = image::RgbaImage::from_raw(raster.width, raster.height, rgba)
            .context("Could not build redacted page image.")?;
        let object = PdfPageImageObject::new_with_size(
            document,
            &image::DynamicImage::ImageRgba8(image),
            width_pts,
            height_pts,
        )?;
        let insert_at = (page_index + 1) as i32;
        let mut replacement = document
            .pages_mut()
            .create_page_at_index(PdfPagePaperSize::Custom(width_pts, height_pts), insert_at)?;
        replacement.objects_mut().add_image_object(object)?;
        replacement.regenerate_content()?;
        document.pages().get(page_index as i32)?.delete()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::{bind, tools};
    use std::path::PathBuf;

    #[test]
    #[ignore = "requires PDFium installed by scripts/setup_pdfium.py"]
    fn redaction_permanently_removes_text_from_saved_pdf() {
        let engine = bind().unwrap();
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reading.pdf");
        let temp = std::env::temp_dir().join(format!("likoma-redact-{}.pdf", std::process::id()));
        std::fs::copy(&fixture, &temp).unwrap();
        let mut doc = engine.load_pdf_from_file(&temp, None).unwrap();
        let before = tools::text_range(&doc, 1, 10_000).unwrap();
        assert!(!before.pages[0].text.trim().is_empty());
        apply(
            &mut doc,
            &[Redaction {
                page: 0,
                quote: "redacted".into(),
                rects: vec![TextRect {
                    left: 0.05,
                    top: 0.05,
                    right: 0.95,
                    bottom: 0.95,
                }],
            }],
        )
        .unwrap();
        let saved =
            std::env::temp_dir().join(format!("likoma-redact-out-{}.pdf", std::process::id()));
        doc.save_to_file(&saved).unwrap();
        drop(doc);
        let reloaded = engine.load_pdf_from_file(&saved, None).unwrap();
        let after = tools::text_range(&reloaded, 1, 10_000).unwrap();
        assert!(after.pages_without_text.contains(&1));
        assert!(!after.pages.iter().any(|page| page.page == 1));
        let _ = std::fs::remove_file(&temp);
        let _ = std::fs::remove_file(&saved);
    }
}
