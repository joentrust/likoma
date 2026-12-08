use crate::pdf::{
    bind,
    forms::{self, FormFields},
    markup,
    ocr::{self, OcrResult},
    render,
    search::{self, Query},
    text::{self, TextRect},
    tools::{self, DocumentInfo, Outline, SearchResults, TextRange},
};
use anyhow::{Context, Result};
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};
use pdfium_render::prelude::*;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::SystemTime,
};
use tokio::sync::oneshot;

const OPEN_DOCUMENTS: usize = 4;

type Reply<T> = oneshot::Sender<Result<T, String>>;

enum Request {
    Info {
        path: PathBuf,
        password: Option<String>,
        reply: Reply<DocumentInfo>,
    },
    Outline {
        path: PathBuf,
        password: Option<String>,
        reply: Reply<Outline>,
    },
    Text {
        path: PathBuf,
        password: Option<String>,
        from_page: usize,
        max_chars: usize,
        reply: Reply<TextRange>,
    },
    Search {
        path: PathBuf,
        password: Option<String>,
        query: Query,
        max_results: usize,
        reply: Reply<SearchResults>,
    },
    Locate {
        path: PathBuf,
        password: Option<String>,
        page: usize,
        quote: String,
        reply: Reply<Located>,
    },
    RenderPage {
        path: PathBuf,
        password: Option<String>,
        page: usize,
        max_side: u32,
        reply: Reply<RenderedPage>,
    },
    FormFields {
        path: PathBuf,
        password: Option<String>,
        reply: Reply<FormFields>,
    },
    OcrPage {
        path: PathBuf,
        password: Option<String>,
        page: usize,
        reply: Reply<OcrResult>,
    },
}

pub(crate) struct RenderedPage {
    pub page: usize,
    pub width: u32,
    pub height: u32,
    pub png_base64: String,
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        output.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        output.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            output.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
        if chunk.len() > 2 {
            output.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
    }
    output
}

fn render_page_png(
    document: &PdfDocument<'_>,
    page: usize,
    max_side: u32,
) -> Result<RenderedPage, String> {
    let count = document.pages().len() as usize;
    if page == 0 || page > count {
        return Err(format!(
            "page {page} is not in this PDF, which has {count} pages"
        ));
    }
    let loaded = document
        .pages()
        .get((page - 1) as i32)
        .map_err(|error| format!("page {page} could not be read: {error}"))?;
    let bounded = max_side.clamp(256, 1600);
    let raster = render(&loaded, bounded as f32, 1.0, bounded as i32)
        .map_err(|error| format!("page {page} could not be rendered: {error:#}"))?;
    let mut rgba = raster.bytes;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgba, raster.width, raster.height, ColorType::Rgba8.into())
        .map_err(|error| format!("page {page} could not be encoded as PNG: {error}"))?;
    Ok(RenderedPage {
        page,
        width: raster.width,
        height: raster.height,
        png_base64: encode_base64(&png),
    })
}

pub(crate) struct Located {
    pub quote: String,
    pub rects: Vec<TextRect>,
}

fn locate(document: &PdfDocument<'_>, page: usize, quote: &str) -> Result<Located, String> {
    let count = document.pages().len() as usize;
    if page == 0 || page > count {
        return Err(format!(
            "page {page} is not in this PDF, which has {count} pages"
        ));
    }
    let loaded = document
        .pages()
        .get((page - 1) as i32)
        .map_err(|error| format!("page {page} could not be read: {error}"))?;
    let extracted = text::extract(&loaded, || true)
        .map_err(|error| format!("page {page} has no usable text: {error:#}"))?;
    let characters: Vec<char> = extracted.glyphs.iter().map(|glyph| glyph.value).collect();
    let query = Query {
        text: quote.trim().to_string(),
        match_case: false,
        whole_word: false,
    };
    let hit = search::find(&characters, &query, 1)
        .into_iter()
        .next()
        .ok_or_else(|| format!("\"{}\" was not found on page {page}", query.text))?;
    let rects = markup::lines(&extracted.glyphs[hit.glyphs.clone()]);
    if rects.is_empty() {
        return Err(format!(
            "the text on page {page} has no position to highlight"
        ));
    }
    Ok(Located {
        quote: hit.matched,
        rects,
    })
}

#[derive(Clone)]
pub(crate) struct Engine(mpsc::Sender<Request>);

type CacheKey = (PathBuf, Option<SystemTime>, bool);

pub(crate) fn resolve(path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("path is required".into());
    }
    let candidate = PathBuf::from(trimmed);
    let absolute = if candidate.is_absolute() {
        candidate
    } else {
        std::env::current_dir()
            .map_err(|error| format!("could not resolve a relative path: {error}"))?
            .join(candidate)
    };
    if !absolute
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
    {
        return Err(format!("{} is not a .pdf file", absolute.display()));
    }
    let canonical = absolute
        .canonicalize()
        .map_err(|error| format!("{} could not be opened: {error}", absolute.display()))?;
    if !canonical.is_file() {
        return Err(format!("{} is not a file", canonical.display()));
    }
    Ok(canonical)
}

fn describe(error: &PdfiumError, path: &Path) -> String {
    match error {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
            format!(
                "{} is password-protected, which is not supported yet",
                path.display()
            )
        }
        _ => format!("{} could not be opened as a PDF: {error}", path.display()),
    }
}

fn document<'a, 'b>(
    engine: &'a Pdfium,
    cache: &'b mut VecDeque<(CacheKey, PdfDocument<'a>)>,
    path: &Path,
    password: Option<&str>,
) -> Result<&'b PdfDocument<'a>, String> {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok();
    let key = (path.to_path_buf(), modified, password.is_some());
    if let Some(index) = cache.iter().position(|(cached, _)| *cached == key) {
        if let Some(entry) = cache.remove(index) {
            cache.push_back(entry);
        }
    } else {
        cache.retain(|((cached, _, _), _)| cached != path);
        let loaded = engine
            .load_pdf_from_file(path, password)
            .map_err(|error| describe(&error, path))?;
        cache.push_back((key, loaded));
        while cache.len() > OPEN_DOCUMENTS {
            cache.pop_front();
        }
    }
    cache
        .back()
        .map(|(_, loaded)| loaded)
        .ok_or_else(|| "no document is open".to_string())
}

fn run(engine: Pdfium, requests: mpsc::Receiver<Request>) {
    let mut cache = VecDeque::new();
    for request in requests {
        match request {
            Request::Info {
                path,
                password,
                reply,
            } => {
                let result =
                    document(&engine, &mut cache, &path, password.as_deref()).and_then(|doc| {
                        tools::document_info(doc).map_err(|error| format!("{error:#}"))
                    });
                let _ = reply.send(result);
            }
            Request::Outline {
                path,
                password,
                reply,
            } => {
                let result =
                    document(&engine, &mut cache, &path, password.as_deref()).map(tools::outline);
                let _ = reply.send(result);
            }
            Request::Text {
                path,
                password,
                from_page,
                max_chars,
                reply,
            } => {
                let result =
                    document(&engine, &mut cache, &path, password.as_deref()).and_then(|doc| {
                        tools::text_range(doc, from_page, max_chars)
                            .map_err(|error| format!("{error:#}"))
                    });
                let _ = reply.send(result);
            }
            Request::Search {
                path,
                password,
                query,
                max_results,
                reply,
            } => {
                let result =
                    document(&engine, &mut cache, &path, password.as_deref()).and_then(|doc| {
                        tools::search_document(doc, &query, max_results)
                            .map_err(|error| format!("{error:#}"))
                    });
                let _ = reply.send(result);
            }
            Request::Locate {
                path,
                password,
                page,
                quote,
                reply,
            } => {
                let result = document(&engine, &mut cache, &path, password.as_deref())
                    .and_then(|doc| locate(doc, page, &quote));
                let _ = reply.send(result);
            }
            Request::RenderPage {
                path,
                password,
                page,
                max_side,
                reply,
            } => {
                let result = document(&engine, &mut cache, &path, password.as_deref())
                    .and_then(|doc| render_page_png(doc, page, max_side));
                let _ = reply.send(result);
            }
            Request::FormFields {
                path,
                password,
                reply,
            } => {
                let result = document(&engine, &mut cache, &path, password.as_deref()).map(|doc| {
                    FormFields {
                        fields: forms::list(doc),
                    }
                });
                let _ = reply.send(result);
            }
            Request::OcrPage {
                path,
                password,
                page,
                reply,
            } => {
                let result = document(&engine, &mut cache, &path, password.as_deref())
                    .and_then(|doc| ocr::recognize_page(doc, page).map_err(|e| format!("{e:#}")));
                let _ = reply.send(result);
            }
        }
    }
}

impl Engine {
    pub fn start() -> Result<Self> {
        let engine = bind()?;
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("pdf-tools".into())
            .spawn(move || run(engine, receiver))
            .context("Could not start the PDF tools thread")?;
        Ok(Self(sender))
    }

    async fn call<T>(&self, build: impl FnOnce(Reply<T>) -> Request) -> Result<T, String> {
        let (reply, response) = oneshot::channel();
        self.0
            .send(build(reply))
            .map_err(|_| "the PDF tools thread has stopped".to_string())?;
        response
            .await
            .map_err(|_| "the PDF tools thread stopped before replying".to_string())?
    }

    pub async fn info(
        &self,
        path: PathBuf,
        password: Option<String>,
    ) -> Result<DocumentInfo, String> {
        self.call(|reply| Request::Info {
            path,
            password,
            reply,
        })
        .await
    }

    pub async fn outline(
        &self,
        path: PathBuf,
        password: Option<String>,
    ) -> Result<Outline, String> {
        self.call(|reply| Request::Outline {
            path,
            password,
            reply,
        })
        .await
    }

    pub async fn text(
        &self,
        path: PathBuf,
        password: Option<String>,
        from_page: usize,
        max_chars: usize,
    ) -> Result<TextRange, String> {
        self.call(|reply| Request::Text {
            path,
            password,
            from_page,
            max_chars,
            reply,
        })
        .await
    }

    pub async fn locate(
        &self,
        path: PathBuf,
        password: Option<String>,
        page: usize,
        quote: String,
    ) -> Result<Located, String> {
        self.call(|reply| Request::Locate {
            path,
            password,
            page,
            quote,
            reply,
        })
        .await
    }

    pub async fn search(
        &self,
        path: PathBuf,
        password: Option<String>,
        query: Query,
        max_results: usize,
    ) -> Result<SearchResults, String> {
        self.call(|reply| Request::Search {
            path,
            password,
            query,
            max_results,
            reply,
        })
        .await
    }

    pub async fn render_page(
        &self,
        path: PathBuf,
        password: Option<String>,
        page: usize,
        max_side: u32,
    ) -> Result<RenderedPage, String> {
        self.call(|reply| Request::RenderPage {
            path,
            password,
            page,
            max_side,
            reply,
        })
        .await
    }

    pub async fn form_fields(
        &self,
        path: PathBuf,
        password: Option<String>,
    ) -> Result<FormFields, String> {
        self.call(|reply| Request::FormFields {
            path,
            password,
            reply,
        })
        .await
    }

    pub async fn ocr_page(
        &self,
        path: PathBuf,
        password: Option<String>,
        page: usize,
    ) -> Result<OcrResult, String> {
        self.call(|reply| Request::OcrPage {
            path,
            password,
            page,
            reply,
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_accepts_only_existing_pdf_files() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reading.pdf");
        assert_eq!(
            resolve(fixture.to_str().unwrap()).unwrap(),
            fixture.canonicalize().unwrap()
        );
        assert!(resolve("").unwrap_err().contains("required"));
        assert!(resolve("/etc/hosts").unwrap_err().contains("not a .pdf"));
        assert!(
            resolve("/definitely/missing.pdf")
                .unwrap_err()
                .contains("could not be opened")
        );
        let directory = std::env::temp_dir().join(format!("likoma-dir-{}.pdf", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        assert!(
            resolve(directory.to_str().unwrap())
                .unwrap_err()
                .contains("not a file")
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
