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
