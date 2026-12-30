//! HEIF-/AVIF-Eingaben dürfen keine externen ISO-BMFF-Datenreferenzen enthalten.
//! Metadatenboxen werden positionsgebunden geprüft, der große mdat-Bereich wird
//! dabei übersprungen. Der Decoder erhält anschließend dieselbe gebundene Datei.

use doppeldecker_core::os_io;
use std::{fs::File, io, ops::Range};

const MAX_BOXES: usize = 4096;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn read_at<const N: usize>(file: &File, offset: u64) -> io::Result<[u8; N]> {
    let mut buffer = [0; N];
    let mut read = 0;
    while read < N {
        let count = match os_io::read_at(file, &mut buffer[read..], offset + read as u64) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        read += count;
    }
    Ok(buffer)
}

struct Boxes<'a> {
    file: &'a File,
    remaining: usize,
}

impl Boxes<'_> {
    fn next(&mut self, range: &mut Range<u64>) -> io::Result<([u8; 4], Range<u64>)> {
        if self.remaining == 0 || range.end - range.start < 8 {
            return Err(invalid());
        }
        self.remaining -= 1;
        let start = range.start;
        let [a, b, c, d, x, y, z, w] = read_at(self.file, start)?;
        let (header, bytes) = match u32::from_be_bytes([a, b, c, d]) {
            0 => (8, range.end - start),
            1 if range.end - start >= 16 => {
                (16, u64::from_be_bytes(read_at(self.file, start + 8)?))
            }
            1 => return Err(invalid()),
            bytes => (8, u64::from(bytes)),
        };
        if bytes < header || bytes > range.end - start {
            return Err(invalid());
        }
        range.start += bytes;
        Ok(([x, y, z, w], (start + header)..range.start))
    }

    fn references(&mut self, range: Range<u64>) -> io::Result<()> {
        if range.end - range.start < 8 {
            return Err(invalid());
        }
        let [0, 0, 0, 0, a, b, c, d] = read_at(self.file, range.start)? else {
            return Err(invalid());
        };
        let count = u32::from_be_bytes([a, b, c, d]) as usize;
        let mut entries = (range.start + 8)..range.end;
        for _ in 0..count {
            let (kind, payload) = self.next(&mut entries)?;
            if !matches!(&kind, b"url " | b"alis")
                || payload.end - payload.start != 4
                || read_at::<4>(self.file, payload.start)? != [0, 0, 0, 1]
            {
                return Err(invalid());
            }
        }
        if !entries.is_empty() {
            return Err(invalid());
        }
        Ok(())
    }

    fn check(&mut self, mut range: Range<u64>, depth: u8) -> io::Result<()> {
        if depth > 8 {
            return Err(invalid());
        }
        while !range.is_empty() {
            let (kind, mut payload) = self.next(&mut range)?;
            match &kind {
                b"meta" => {
                    if payload.end - payload.start < 4 {
                        return Err(invalid());
                    }
                    payload.start += 4;
                    self.check(payload, depth + 1)?;
                }
                b"moov" | b"trak" | b"mdia" | b"minf" | b"dinf" => {
                    self.check(payload, depth + 1)?
                }
                b"dref" => self.references(payload)?,
                b"rmra" | b"rmda" | b"rdrf" => return Err(invalid()),
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) fn check_local_references(file: &File) -> io::Result<()> {
    Boxes {
        file,
        remaining: MAX_BOXES,
    }
    .check(0..file.metadata()?.len(), 0)
}

#[cfg(test)]
#[test]
fn heif_erlaubt_nur_interne_referenzen_und_ueberspringt_mediennutzlast() {
    use std::io::Write;
    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut result = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
        result.extend(kind);
        result.extend(payload);
        result
    }
    let check = |url: &[u8]| {
        let mut references = [0, 0, 0, 0, 0, 0, 0, 1].to_vec();
        references.extend(bx(b"url ", url));
        let mut meta = vec![0; 4];
        meta.extend(bx(b"dinf", &bx(b"dref", &references)));
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bx(b"meta", &meta)).unwrap();
        file.write_all(&bx(b"mdat", b"beliebiger codierter Inhalt"))
            .unwrap();
        check_local_references(&file)
    };
    assert!(check(&[0, 0, 0, 1]).is_ok());
    assert_eq!(
        check(b"\0\0\0\0https://example.invalid")
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}
