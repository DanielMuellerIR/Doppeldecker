//! Prozessweite Sprachwahl für benutzersichtbare Meldungen aus `doppeldecker-core`,
//! `src-tauri` und `doppeldecker-cli`.
//!
//! Die Sprache wird beim Programmstart einmalig aus den Desktop-Einstellungen
//! (bzw. in der CLI aus `--lang` / `DOPPELDECKER_LANG` / System-Locale) gesetzt.
//! Standard bleibt [`UiLang::De`], sodass bestehende Rust-Tests ohne explizite
//! Umschaltung stabil bleiben und historische Migrationskonstanten (z. B. Queue-v19)
//! niemals angetastet werden.

use std::sync::atomic::{AtomicU8, Ordering};

/// Aufgelöste Ausgabesprache für benutzersichtbare Texte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UiLang {
    De = 0,
    En = 1,
}

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(UiLang::De as u8);

std::thread_local! {
    static THREAD_LANG_OVERRIDE: std::cell::Cell<Option<UiLang>> = const { std::cell::Cell::new(None) };
}

/// Bindet die prozessweite Ausgabesprache beim App- oder CLI-Start.
pub fn set_active_language(lang: UiLang) {
    ACTIVE_LANG.store(lang as u8, Ordering::Relaxed);
}

/// Liefert die aktuell wirksame Ausgabesprache.
pub fn active_language() -> UiLang {
    if let Some(override_lang) = THREAD_LANG_OVERRIDE.with(|cell| cell.get()) {
        return override_lang;
    }
    match ACTIVE_LANG.load(Ordering::Relaxed) {
        1 => UiLang::En,
        _ => UiLang::De,
    }
}

/// Kurzform für zweisprachige Formatierungen (`if is_en() { ... } else { ... }`).
#[inline]
pub fn is_en() -> bool {
    active_language() == UiLang::En
}

/// Wählt einen statischen deutschen oder englischen Text passend zur aktiven Sprache.
#[inline]
pub fn tr(de: &'static str, en: &'static str) -> &'static str {
    if is_en() {
        en
    } else {
        de
    }
}

/// Führt eine Closure mit vorübergehender Thread-lokaler Sprache aus,
/// ohne parallele Threads im selben Prozess zu beeinflussen.
pub fn with_language<R>(lang: UiLang, f: impl FnOnce() -> R) -> R {
    struct Guard(Option<UiLang>);
    impl Drop for Guard {
        fn drop(&mut self) {
            THREAD_LANG_OVERRIDE.with(|cell| cell.set(self.0));
        }
    }
    let previous = THREAD_LANG_OVERRIDE.with(|cell| cell.replace(Some(lang)));
    let _guard = Guard(previous);
    f()
}

#[cfg(target_os = "windows")]
pub fn detect_windows_ui_language() -> Option<String> {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let mut num_languages: u32 = 0;
    let mut buf_len: u32 = 0;
    // SAFETY: Null-Zeiger fragt gemäß Win32-Vertrag die benötigte Puffergröße in UTF-16-Codeunits ab.
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut num_languages,
            std::ptr::null_mut(),
            &mut buf_len,
        )
    };
    if ok == 0 || buf_len == 0 {
        return None;
    }
    let mut buffer = vec![0u16; buf_len as usize];
    // SAFETY: `buffer` besitzt genau `buf_len` UTF-16-Codeunits für die Doppel-NUL-Sprachliste.
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut num_languages,
            buffer.as_mut_ptr(),
            &mut buf_len,
        )
    };
    if ok == 0 || buf_len == 0 {
        return None;
    }
    let used = &buffer[..(buf_len as usize).min(buffer.len())];
    for entry in used.split(|&unit| unit == 0) {
        if entry.is_empty() {
            break;
        }
        if let Ok(text) = String::from_utf16(entry) {
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
pub fn detect_windows_user_locale() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buffer = [0u16; 85];
    // SAFETY: buffer bietet Platz für LOCALE_NAME_MAX_LENGTH (85) UTF-16-Codeunits.
    let len = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if len <= 1 {
        return None;
    }
    let slice = &buffer[..(len as usize - 1)];
    let text = String::from_utf16(slice).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tr_und_with_language_schalten_threadlokal_ohne_seiteneffekte() {
        assert_eq!(tr("Ordner", "Folder"), "Ordner");
        let en = with_language(UiLang::En, || {
            assert!(is_en());
            tr("Ordner", "Folder")
        });
        assert_eq!(en, "Folder");
        assert!(!is_en());
        assert_eq!(tr("Ordner", "Folder"), "Ordner");
    }
}
