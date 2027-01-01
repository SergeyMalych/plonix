//! Just enough of the zip format to read an app package: APKs, split-APK
//! bundles (.apks, .xapk) and iOS .ipa files are all zip files. Reads the
//! central directory and unpacks one entry at a time (stored or deflated),
//! with a cap on how large an entry may grow.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};

/// An entry in the central directory.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub compressed: u64,
    pub size: u64,
    offset: u64,
}

pub struct Zip {
    file: std::fs::File,
    pub entries: Vec<Entry>,
}

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Zip {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let len = file.metadata()?.len();
        if len < 22 {
            bail!("not a zip file");
        }
        // The end record sits in the last 64 KiB + 22 bytes.
        let tail = len.min(65_557);
        file.seek(SeekFrom::Start(len - tail))?;
        let mut buf = vec![0u8; tail as usize];
        file.read_exact(&mut buf)?;
        let at = (0..=buf.len() - 22).rev().find(|&i| u32le(&buf, i) == 0x0605_4b50).ok_or_else(|| anyhow!("not a zip file (no end record)"))?;
        let count = u16le(&buf, at + 10) as usize;
        let size = u32le(&buf, at + 12) as u64;
        let start = u32le(&buf, at + 16) as u64;
        if start == 0xffff_ffff || count == 0xffff {
            bail!("this package is a zip64 file, which Plonix does not read yet");
        }
        if start + size > len || size > 64 * 1024 * 1024 {
            bail!("the zip file's directory is damaged");
        }
        file.seek(SeekFrom::Start(start))?;
        let mut dir = vec![0u8; size as usize];
        file.read_exact(&mut dir)?;
        let mut entries = Vec::with_capacity(count);
        let mut i = 0usize;
        while i + 46 <= dir.len() && entries.len() < count {
            if u32le(&dir, i) != 0x0201_4b50 {
                bail!("the zip file's directory is damaged");
            }
            let method = u16le(&dir, i + 10);
            let compressed = u32le(&dir, i + 20) as u64;
            let usize_ = u32le(&dir, i + 24) as u64;
            let n = u16le(&dir, i + 28) as usize;
            let extra = u16le(&dir, i + 30) as usize;
            let comment = u16le(&dir, i + 32) as usize;
            let offset = u32le(&dir, i + 42) as u64;
            if i + 46 + n > dir.len() {
                bail!("the zip file's directory is damaged");
            }
            let name = String::from_utf8_lossy(&dir[i + 46..i + 46 + n]).to_string();
            entries.push(Entry { name, method, compressed, size: usize_, offset });
            i += 46 + n + extra + comment;
        }
        Ok(Self { file, entries })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Unpacks one entry, refusing one larger than `max` bytes.
    pub fn read(&mut self, e: &Entry, max: u64) -> Result<Vec<u8>> {
        if e.size > max {
            bail!("{} is larger than expected ({} bytes)", e.name, e.size);
        }
        self.file.seek(SeekFrom::Start(e.offset))?;
        let mut head = [0u8; 30];
        self.file.read_exact(&mut head)?;
        if u32le(&head, 0) != 0x0403_4b50 {
            bail!("the zip entry {} is damaged", e.name);
        }
        let skip = u16le(&head, 26) as i64 + u16le(&head, 28) as i64;
        self.file.seek(SeekFrom::Current(skip))?;
        let raw = (&mut self.file).take(e.compressed);
        let mut out = Vec::with_capacity(e.size.min(max) as usize);
        match e.method {
            0 => {
                raw.take(max + 1).read_to_end(&mut out)?;
            }
            8 => {
                flate2::read::DeflateDecoder::new(raw).take(max + 1).read_to_end(&mut out).with_context(|| format!("unpacking {}", e.name))?;
            }
            m => bail!("{} is packed in a way Plonix does not read (method {m})", e.name),
        }
        if out.len() as u64 > max {
            bail!("{} is larger than expected", e.name);
        }
        Ok(out)
    }

    /// Unpacks one entry into a file.
    pub fn extract(&mut self, e: &Entry, dest: &Path, max: u64) -> Result<()> {
        let data = self.read(e, max)?;
        std::fs::write(dest, data).with_context(|| format!("writing {}", dest.display()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// Writes a small zip with the given entries, deflated or stored.
    pub(crate) fn make(path: &Path, files: &[(&str, &[u8], bool)]) {
        let mut out = vec![];
        let mut central = vec![];
        for (name, data, deflate) in files {
            let body = if *deflate {
                let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let off = out.len() as u32;
            let method: u16 = if *deflate { 8 } else { 0 };
            let mut local = vec![];
            local.extend(0x0403_4b50u32.to_le_bytes());
            local.extend([20, 0, 0, 0]);
            local.extend(method.to_le_bytes());
            local.extend([0; 8]); // time, date, crc
            local.extend((body.len() as u32).to_le_bytes());
            local.extend((data.len() as u32).to_le_bytes());
            local.extend((name.len() as u16).to_le_bytes());
            local.extend(0u16.to_le_bytes());
            local.extend(name.as_bytes());
            out.extend(local);
            out.extend(&body);
            central.extend(0x0201_4b50u32.to_le_bytes());
            central.extend([20, 0, 20, 0, 0, 0]);
            central.extend(method.to_le_bytes());
            central.extend([0; 8]);
            central.extend((body.len() as u32).to_le_bytes());
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend([0; 12]); // extra, comment, disk, internal and external attributes
            central.extend(off.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend([0; 2]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let dir = std::env::temp_dir().join(format!("plonix-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.zip");
        let big = vec![b'x'; 5000];
        make(&p, &[("AndroidManifest.xml", b"hello", false), ("lib/x.so", &big, true)]);
        let mut z = Zip::open(&p).unwrap();
        assert_eq!(z.entries.len(), 2);
        let e = z.find("AndroidManifest.xml").unwrap().clone();
        assert_eq!(z.read(&e, 100).unwrap(), b"hello");
        let e = z.find("lib/x.so").unwrap().clone();
        assert_eq!(z.read(&e, 10_000).unwrap(), big);
        assert!(z.read(&e, 100).is_err());
        std::fs::write(dir.join("b.zip"), b"not a zip at all, sorry").unwrap();
        assert!(Zip::open(&dir.join("b.zip")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
