use super::render;
use anyhow::{Context, Result, bail};
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};
use pdfium_render::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct OcrResult {
    pub page: usize,
    pub text: String,
}

struct TempPng(PathBuf);

impl Drop for TempPng {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn write_temp_png(document: &PdfDocument<'_>, page: usize) -> Result<TempPng> {
    let count = document.pages().len() as usize;
    if page == 0 || page > count {
        bail!("Page {page} is not in this PDF, which has {count} pages.");
    }
    let loaded = document.pages().get((page - 1) as i32)?;
    let raster = render(&loaded, 1800.0, 1.0, 2000)?;
    let mut rgba = raster.bytes;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgba, raster.width, raster.height, ColorType::Rgba8.into())
        .context("Could not encode page image for OCR.")?;
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("likoma-ocr-{}-{id}.png", std::process::id()));
    fs::write(&path, png).context("Could not write temporary OCR image.")?;
    Ok(TempPng(path))
}

#[cfg(target_os = "macos")]
fn recognize_file(path: &Path) -> Result<String> {
    let script = r#"
ObjC.import("Foundation");
ObjC.import("Vision");
ObjC.import("AppKit");
function run(argv) {
  var imagePath = argv[0];
  var nsImage = $.NSImage.alloc.initWithContentsOfFile(imagePath);
  if (!nsImage || nsImage.isNil()) { throw new Error("Could not load image"); }
  var cgRef = nsImage.CGImageForProposedRectContextHints(null, null, null);
  var request = $.VNRecognizeTextRequest.alloc.init;
  request.recognitionLevel = 0;
  request.usesLanguageCorrection = true;
  var handler = $.VNImageRequestHandler.alloc.initWithCGImageOptions(cgRef, $.NSDictionary.dictionary);
  var err = Ref();
  var ok = handler.performRequestsError($.NSArray.arrayWithObject(request), err);
  if (!ok) { throw new Error("Vision OCR failed"); }
  var results = request.results;
  var lines = [];
  if (results && !results.isNil()) {
    var count = results.count;
    for (var i = 0; i < count; i++) {
      var obs = results.objectAtIndex(i);
      var cands = obs.topCandidates(1);
      if (cands && cands.count > 0) {
        lines.push(ObjC.unwrap(cands.objectAtIndex(0).string));
      }
    }
  }
  return lines.join("\n");
}
"#;
    let output = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", script, "--"])
        .arg(path)
        .output()
        .context("Could not launch macOS Vision OCR.")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("macOS Vision OCR failed: {}", stderr.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(target_os = "windows")]
fn recognize_file(path: &Path) -> Result<String> {
    let script = r#"
param([string]$ImagePath)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($op, $type) {
  $task = $asTaskGeneric.MakeGenericMethod($type).Invoke($null, @($op))
  $task.Wait()
  $task.Result
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($ImagePath)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
Write-Output $result.Text
"#;
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .arg(path)
        .output()
        .context("Could not launch Windows OCR.")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Windows OCR failed: {}", stderr.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn recognize_file(_path: &Path) -> Result<String> {
    bail!("Native OCR is supported on macOS and Windows.")
}

pub(crate) fn recognize_page(document: &PdfDocument<'_>, page: usize) -> Result<OcrResult> {
    let temp = write_temp_png(document, page)?;
    let text = recognize_file(&temp.0)?;
    Ok(OcrResult { page, text })
}
