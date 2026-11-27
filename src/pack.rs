//! Turning a session into upload-ready files: every line is masked (`redact`), then gzipped
//! into a private temp folder. The SHA-256 of the masked, uncompressed text goes along as
//! metadata. Packing before the confirm prompt lets the summary show real numbers.

use anyhow::{Context, Result};
use flate2::{write::GzEncoder, Compression};
use indicatif::ProgressBar;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::redact::{self, Counts};
use crate::sources::{hex, Content, Part, Session};

pub struct PackedPart {
    pub remote: String,
    pub gz_path: PathBuf,
    pub gz_size: u64,
    pub sha256: String,
}

pub struct Packed {
    pub parts: Vec<PackedPart>,
    pub counts: Counts,
    pub gz_size: u64,
}

/// Counts bytes and hashes everything written through it.
struct Tee<W: Write> {
    inner: W,
    hasher: Sha256,
}

impl<W: Write> Write for Tee<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Write the masked text of one part to `out`. Advances `progress` by source bytes read.
pub fn write_masked(part: &Part, out: &mut dyn Write, counts: &mut Counts, progress: &ProgressBar) -> io::Result<()> {
    match &part.content {
        Content::File(path) => {
            let f = File::open(path)?;
            let reader = BufReader::with_capacity(256 * 1024, progress.wrap_read(f));
            redact::redact_stream(reader, out, counts)?;
        }
        Content::Lines(lines) => {
            for l in lines {
                out.write_all(&redact::redact_line(l, counts))?;
                progress.inc(l.len() as u64);
            }
        }
    }
    Ok(())
}

pub fn pack(session: &Session, dir: &Path, n: usize, progress: &ProgressBar) -> Result<Packed> {
    let mut counts = Counts::default();
    let mut parts = Vec::with_capacity(session.parts.len());
    let mut total = 0u64;
    for (i, part) in session.parts.iter().enumerate() {
        let gz_path = dir.join(format!("{n}-{i}.jsonl.gz"));
        let file = File::create(&gz_path).with_context(|| format!("creating {}", gz_path.display()))?;
        let mut tee = Tee {
            inner: GzEncoder::new(BufWriter::new(file), Compression::default()),
            hasher: Sha256::new(),
        };
        write_masked(part, &mut tee, &mut counts, progress)
            .with_context(|| format!("reading {}", part.remote))?;
        let sha256 = hex(&tee.hasher.finalize_reset());
        tee.inner.finish()?.flush()?;
        let gz_size = std::fs::metadata(&gz_path)?.len();
        total += gz_size;
        parts.push(PackedPart { remote: part.remote.clone(), gz_path, gz_size, sha256 });
    }
    Ok(Packed { parts, counts, gz_size: total })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Tool;
    use flate2::read::GzDecoder;
    use std::io::Read;

    #[test]
    fn packs_masked_gzip() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("s.jsonl");
        std::fs::write(&src, "{\"t\":\"key AKIAIOSFODNN7EXAMPLE\"}\n{\"t\":\"hello\"}\n").unwrap();
        let session = Session {
            tool: Tool::Claude,
            id: "s".into(),
            project: "p".into(),
            project_path: "p".into(),
            title: "t".into(),
            started: None,
            ended: None,
            msgs: 2,
            size: 0,
            parts: vec![Part { remote: ".claude/projects/p/s.jsonl".into(), content: Content::File(src) }],
            fingerprint: "fp".into(),
        };
        let p = pack(&session, dir.path(), 0, &ProgressBar::hidden()).unwrap();
        assert_eq!(p.counts.secrets_total(), 1);
        let mut text = String::new();
        GzDecoder::new(File::open(&p.parts[0].gz_path).unwrap()).read_to_string(&mut text).unwrap();
        assert_eq!(text, "{\"t\":\"key [REDACTED:aws_key]\"}\n{\"t\":\"hello\"}\n");
        assert_eq!(p.parts[0].sha256, hex(&Sha256::digest(text.as_bytes())));
    }
}
