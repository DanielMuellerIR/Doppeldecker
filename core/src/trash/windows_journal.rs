//! Größenvertrag des Windows-Papierkorbs. Der Leser muss auch nach dem
//! letzten Statuswechsel noch jedes selbst erzeugte Journal lesen können.
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;

pub(super) const MAX_JOURNAL_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const WINDOWS_JOURNAL_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WindowsTrashEntry {
    pub(super) original: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sandbox_target: Option<PathBuf>,
    pub(super) device: Option<u64>,
    pub(super) inode: Option<u64>,
    pub(super) inode_high: Option<u64>,
    pub(super) is_dir: bool,
    pub(super) status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) failure: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WindowsTrashJournal {
    pub(super) version: u32,
    pub(super) batch_id: String,
    pub(super) sandbox_mode: bool,
    pub(super) entries: Vec<WindowsTrashEntry>,
}

const FAILURE_CHARS: usize = 512;

pub(super) fn failure_text(text: &str) -> String {
    text.chars().take(FAILURE_CHARS).collect()
}

impl WindowsTrashJournal {
    pub(super) fn payload(&self) -> io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(io::Error::other(tr(
                "Papierkorb-Journal zu groß",
                "Recycle Bin journal too large",
            )));
        }
        Ok(bytes)
    }

    pub(super) fn parts(mut self) -> io::Result<Vec<Self>> {
        let entries = std::mem::take(&mut self.entries);
        let header = self.payload()?.len();
        let mut size = header;
        let mut parts = Vec::new();
        for entry in entries {
            // Ein Steuerzeichen belegt in JSON höchstens sechs Bytes. Dazu
            // kommen Feldname, Komma und der längste Zustand „executing“.
            let weight = serde_json::to_vec(&entry).map_err(io::Error::other)?.len()
                + 6 * FAILURE_CHARS
                + 32;
            if header + weight > MAX_JOURNAL_BYTES as usize {
                return Err(io::Error::other(tr(
                    "Papierkorb-Eintrag zu groß",
                    "Recycle Bin entry too large",
                )));
            }
            if size + weight > MAX_JOURNAL_BYTES as usize {
                let full = std::mem::take(&mut self.entries);
                parts.push(Self {
                    entries: full,
                    ..self.clone()
                });
                size = header;
            }
            self.entries.push(entry);
            size += weight;
        }
        if !self.entries.is_empty() {
            parts.push(self);
        }
        Ok(parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grosse_auswahl_bleibt_mit_maximalen_fehlertexten_lesbar() {
        let journal = WindowsTrashJournal {
            version: WINDOWS_JOURNAL_VERSION,
            batch_id: "a".repeat(16),
            sandbox_mode: false,
            entries: (0..1600)
                .map(|i| WindowsTrashEntry {
                    original: PathBuf::from(format!("{}-{i}", "x".repeat(3000))),
                    sandbox_target: None,
                    device: Some(1),
                    inode: Some(i),
                    inode_high: Some(0),
                    is_dir: false,
                    status: "planned".into(),
                    failure: None,
                })
                .collect(),
        };
        assert!(journal.payload().is_err());
        let parts = journal.parts().unwrap();
        assert!(parts.len() > 1);
        let mut count = 0;
        for mut part in parts {
            for entry in &mut part.entries {
                entry.failure = Some(failure_text(&"\0".repeat(5000)));
                entry.status = "executing".into();
            }
            let decoded: WindowsTrashJournal =
                serde_json::from_slice(&part.payload().unwrap()).unwrap();
            count += decoded.entries.len();
        }
        assert_eq!(count, 1600);
    }
}
