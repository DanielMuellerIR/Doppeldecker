//! Passive Plattformdecoder sehen nur gebundene Dateien oder Deskriptoren.

use doppeldecker_core::{preview::PreviewContent, Cancel};
use std::{io, path::Path};

#[path = "preview_platform_worker.rs"]
mod worker;

pub(crate) use worker::run_worker;

pub(super) fn render_path(path: &Path, cancel: &Cancel) -> io::Result<PreviewContent> {
    worker::render_path(path, cancel)
}

#[cfg(unix)]
pub(super) fn render_file(file: &std::fs::File, cancel: &Cancel) -> io::Result<PreviewContent> {
    worker::render_file(file, cancel)
}
