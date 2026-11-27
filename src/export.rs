//! Offline fallback: write the chosen (already masked) sessions into one zip that mirrors the
//! R2 layout (`<Folder>/.claude/...`), for networks that block the upload server.

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::pack::Packed;

pub fn write_zip(out: &Path, folder: &str, packed: &[&Packed], manifest: &str) -> Result<()> {
    let file = File::create(out).with_context(|| format!("creating {}", out.display()))?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    for p in packed {
        for part in &p.parts {
            zip.start_file(format!("{folder}/{}", part.remote), opts)?;
            let mut src = GzDecoder::new(File::open(&part.gz_path)?);
            io::copy(&mut src, &mut zip)?;
        }
    }
    zip.start_file(format!("{folder}/manifest.txt"), opts)?;
    zip.write_all(manifest.as_bytes())?;
    zip.finish()?;
    Ok(())
}
