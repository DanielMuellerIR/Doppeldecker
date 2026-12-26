//! Anzeige- und Klassenvertrag der gewöhnlichen Umbenennung vor der Namenseingabe.

use crate::i18n::tr;
use crate::{coded_error, ErrorCode, ProviderKind, RenameExecutionClass};
use std::io;
use std::path::Path;

pub fn validate_ordinary_rename_request(
    provider: ProviderKind,
    root: &Path,
    source: &Path,
    new_name: &str,
    expected: Option<RenameExecutionClass>,
) -> io::Result<String> {
    let name = crate::validate_interactive_rename_request(root, source, new_name)?;
    if source.file_name().and_then(|v| v.to_str()) == Some(name.as_str()) {
        return Err(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Der neue Name ist mit dem bisherigen identisch",
                "The new name is identical to the existing one",
            ),
        ));
    }
    validate_ordinary_rename_class(provider, expected)?;
    // Derselbe Providerparser muss vor Profilauflösung und mutierenden Proben
    // bereits Root, Quelle und vollständiges Ziel akzeptieren.
    let destination = source.with_file_name(&name);
    // Die Parser melden sonst ungültige Serverdaten; hier stammen sie vom Nutzer.
    let invalid_input = |error: io::Error| {
        coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            error.to_string(),
        )
    };
    match provider {
        ProviderKind::Ftps => {
            for path in [root, source, destination.as_path()] {
                let _ = crate::ftps::map_virtual_path("/", path).map_err(invalid_input)?;
            }
        }
        ProviderKind::Smb => {
            for path in [root, source, destination.as_path()] {
                let _ = crate::smb::map_virtual_path("/", path).map_err(invalid_input)?;
            }
        }
        ProviderKind::WebDav => crate::webdav::validate_ordinary_rename_path(source, &name)?,
        _ => {}
    }
    Ok(name)
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RenameInteractionContract {
    Existing,
    Confirmed {
        execution_class: RenameExecutionClass,
        limitations: Vec<String>,
    },
    Blocked {
        blockers: Vec<String>,
    },
}

/// Beschreibt die eigene WebDAV-Wirkung, ohne eine Sitzung oder Sync-Fähigkeit
/// freizugeben. Andere Provider behalten ihre bisherigen frischen Rename-Proben.
pub fn ordinary_rename_contract(provider: ProviderKind) -> RenameInteractionContract {
    match provider {
        ProviderKind::WebDav => RenameInteractionContract::Confirmed {
            execution_class: RenameExecutionClass::BestEffort,
            limitations: vec![
                tr(
                    "Genau ein MOVE verwendet Overwrite: F für den Zielnamen. Bei Dateien bindet If-Match die Quellversion; bei Collections werden der vollständige Quellbestand und die Eltern frisch geprüft. Das Ergebnis wird unabhängig zurückgelesen, ohne künstliche Schreib- oder Löschprobe.",
                    "A single MOVE uses Overwrite: F for the target name. For files, If-Match binds the source version; for collections, the complete source listing and parents are freshly verified. The result is read back independently without synthetic write or delete probes.",
                ).into(),
                tr(
                    "Die Serverbedingungen sind nicht verhaltensgeprüft: Missachtet der Server Overwrite: F, könnte ein gerade entstandenes Ziel unwiederbringlich ersetzt werden. Dauerhafte Speicherung ist nicht bewiesen. Bei unklarem Ausgang beide Namen prüfen; kein automatisches Wiederholen oder Entfernen.",
                    "Server preconditions are not behavior-tested: if the server ignores Overwrite: F, a newly created target could be irrecoverably replaced. Durable storage is not proven. On an unclear outcome, check both names; no automatic retry or deletion.",
                ).into(),
                crate::remote_rename::source_path_binding_limitation().into(),
                crate::webdav::namespace_binding_limitation().into(),
                tr(
                    "Ein gleichzeitiger Austausch desselben Serverpfads mit identischen beobachtbaren Belegen ist nicht ausschließbar. Collection-ETags sind Versionsbelege und keine stabilen Ordneridentitäten; nur die vollständig belegte eigene Namensänderung erlaubt eine neue unmittelbare Elternversion.",
                    "Concurrent replacement of the same server path with identical observable proofs cannot be excluded. Collection ETags are version proofs rather than stable folder identities; only a fully verified rename permits a new immediate parent version.",
                ).into(),
            ],
        },
        ProviderKind::Sftp => RenameInteractionContract::Confirmed {
            execution_class: RenameExecutionClass::BestEffort,
            limitations: vec![crate::sftp::sftp_write_limitation().into()],
        },
        _ => RenameInteractionContract::Existing,
    }
}

pub fn validate_ordinary_rename_class(
    provider: ProviderKind,
    expected: Option<RenameExecutionClass>,
) -> io::Result<()> {
    match ordinary_rename_contract(provider) {
        RenameInteractionContract::Confirmed { execution_class, .. }
            if expected == Some(execution_class) => Ok(()),
        RenameInteractionContract::Existing if expected.is_none() => Ok(()),
        RenameInteractionContract::Blocked { blockers } => Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            blockers.join("; "),
        )),
        _ => Err(coded_error(
            io::ErrorKind::Interrupted,
            ErrorCode::PlanDrift,
            tr(
                "Die angezeigte Ausführungsklasse der Umbenennung stimmt nicht überein; erneut vorbereiten",
                "The displayed rename execution class does not match; prepare again",
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providerungueltige_pfade_scheitern_vor_profil_und_proben() {
        let mut accepted = Vec::new();
        for (provider, root, source) in [
            (ProviderKind::Ftps, "/pa\nne", "/pa\nne/alt.txt".to_owned()),
            (ProviderKind::Ftps, "/pane", "/pane/al\nt.txt".to_owned()),
            (ProviderKind::Smb, "/pa\\ne", "/pa\\ne/alt.txt".to_owned()),
            (ProviderKind::Smb, "/pane", "/pane/alt\\txt".to_owned()),
            (
                ProviderKind::Smb,
                "/pane",
                format!("/pane/{}", "a".repeat(256)),
            ),
            (
                ProviderKind::Smb,
                "/",
                format!("/{}", vec!["a".repeat(255); 129].join("/")),
            ),
        ] {
            match validate_ordinary_rename_request(
                provider,
                Path::new(root),
                Path::new(&source),
                "neu.txt",
                None,
            ) {
                Err(error) => assert_eq!(crate::error_code(&error), ErrorCode::InvalidInput),
                Ok(_) => accepted.push(format!("{provider:?}: {source:?}")),
            }
        }
        assert!(
            accepted.is_empty(),
            "Providerungültige Pfade passierten die reine Vorprüfung: {accepted:?}"
        );
    }

    #[test]
    fn providerungueltige_namen_scheitern_vor_profil_und_proben() {
        let mut accepted = Vec::new();
        for (provider, name) in [
            (ProviderKind::Ftps, "ungueltig\nname".to_owned()),
            (ProviderKind::Ftps, "ungueltig\rname".to_owned()),
            (ProviderKind::Smb, "ungueltig\nname".to_owned()),
            (ProviderKind::Smb, "ungueltig\\name".to_owned()),
            (ProviderKind::Smb, "a".repeat(256)),
        ] {
            match validate_ordinary_rename_request(
                provider,
                Path::new("/pane"),
                Path::new("/pane/alt.txt"),
                &name,
                None,
            ) {
                Err(error) => assert_eq!(crate::error_code(&error), ErrorCode::InvalidInput),
                Ok(_) => accepted.push(format!("{provider:?}: {name:?}")),
            }
        }
        assert!(
            accepted.is_empty(),
            "Providerungültige Namen passierten die reine Vorprüfung: {accepted:?}"
        );
        for (provider, name) in [
            (ProviderKind::Ftps, "Grüße.txt"),
            (ProviderKind::Ftps, "literal\\name"),
            (ProviderKind::Smb, "Grüße.txt"),
            (ProviderKind::Local, "lokal\nzulässig"),
        ] {
            assert_eq!(
                validate_ordinary_rename_request(
                    provider,
                    Path::new("/pane"),
                    Path::new("/pane/alt.txt"),
                    name,
                    None
                )
                .unwrap(),
                name
            );
        }
    }
}
