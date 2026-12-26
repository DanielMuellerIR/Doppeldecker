//! Wirkungsspezifischer Vertrag für eine interaktiv angeforderte Ordneraddition.

use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::tr;
use crate::{coded_error, ErrorCode, ProviderKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryCreateExecutionClass {
    Assured,
    BestEffort,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DirectoryCreateContract {
    pub execution_class: Option<DirectoryCreateExecutionClass>,
    pub limitations: Vec<String>,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DirectoryCreateReport {
    pub path: PathBuf,
    pub execution_class: DirectoryCreateExecutionClass,
    pub limitations: Vec<String>,
}

/// Diese reine Beschreibung erteilt keine Fähigkeit. Die Ausführung prüft den
/// tatsächlichen Endpunkt, Elternbestand und Serverbedingungen erneut.
pub fn directory_create_contract(provider: ProviderKind) -> DirectoryCreateContract {
    match provider {
        ProviderKind::WebDav => DirectoryCreateContract {
            execution_class: Some(DirectoryCreateExecutionClass::BestEffort),
            limitations: vec![
                tr(
                    "Best Effort: Der Server erhält genau eine Ordneranlage. Eltern und vorhandene Namen werden vorher frisch geprüft und das Ergebnis danach zurückgelesen; eine atomare Collection-Elternbedingung besteht nicht. Es gibt keine künstliche Schreib- oder Löschprobe.",
                    "Best effort: The server receives exactly one directory creation request. Parent and existing names are freshly checked beforehand and the result is read back afterwards; there is no atomic collection parent precondition. No synthetic write or delete probe is performed.",
                )
                .into(),
                tr(
                    "Anlegeantwort und Rücklesen beweisen nicht in jedem Fall denselben neuen Ordner oder eine dauerhafte Speicherung. Bei unklarem Ausgang bleibt der mögliche neue Ordner zur Prüfung stehen; kein automatisches Wiederholen oder Entfernen.",
                    "The creation response and readback do not always prove the same newly created folder or durable storage. On an unclear outcome, the potential new folder is left in place for inspection; no automatic retry or removal occurs.",
                )
                .into(),
                crate::webdav::namespace_binding_limitation().into(),
            ],
            blockers: Vec::new(),
        },
        ProviderKind::Sftp | ProviderKind::Ftps => DirectoryCreateContract {
            execution_class: Some(DirectoryCreateExecutionClass::BestEffort),
            limitations: vec![if provider == ProviderKind::Sftp { crate::sftp::sftp_write_limitation() } else { crate::remote_real_mode::ordinary_remote_limitation(provider) }.into()],
            blockers: Vec::new(),
        },
        _ => DirectoryCreateContract {
            execution_class: Some(DirectoryCreateExecutionClass::Assured),
            limitations: Vec::new(),
            blockers: Vec::new(),
        },
    }
}

pub fn validate_directory_create_class(
    provider: ProviderKind,
    expected: DirectoryCreateExecutionClass,
) -> io::Result<()> {
    let contract = directory_create_contract(provider);
    match contract.execution_class {
        Some(class) if class == expected => Ok(()),
        Some(_) => Err(coded_error(
            io::ErrorKind::Interrupted,
            ErrorCode::PlanDrift,
            tr(
                "Die angezeigte Ausführungsklasse der Ordneranlage stimmt nicht überein; erneut vorbereiten",
                "The displayed execution class for directory creation does not match; prepare again",
            ),
        )),
        None => Err(coded_error(io::ErrorKind::Unsupported, ErrorCode::Unsupported, contract.blockers.join("; "))),
    }
}

pub fn validate_directory_create_name(name: &str) -> io::Result<String> {
    let name = crate::validate_file_name(name)?;
    if name.len() > 4096 || name.chars().any(char::is_control) {
        return Err(invalid(tr(
            "Ordnername ist zu lang oder enthält Steuerzeichen",
            "Folder name is too long or contains control characters",
        )));
    }
    Ok(name)
}

/// Vor Profilauflösung, Verbindung oder Probe prüfen. Insbesondere darf ein
/// relativer Elternpfad nicht still am Profilroot landen.
pub fn validate_directory_create_request(parent: &Path, name: &str) -> io::Result<String> {
    let name = validate_directory_create_name(name)?;
    let text = parent.to_str().ok_or_else(|| {
        invalid(tr(
            "Ordner-Elternpfad ist nicht UTF-8",
            "Folder parent path is not valid UTF-8",
        ))
    })?;
    if text.len().saturating_add(name.len()).saturating_add(1) > 4096
        || text.chars().any(char::is_control)
    {
        return Err(invalid(tr(
            "Ordneranlage benötigt einen sicheren absoluten Elternpfad und Namen",
            "Directory creation requires a safe absolute parent path and name",
        )));
    }
    if text.starts_with('/') {
        if text.contains("//") {
            return Err(invalid(tr(
                "Ordneranlage benötigt einen sicheren absoluten Elternpfad und Namen",
                "Directory creation requires a safe absolute parent path and name",
            )));
        }
        let parts = text
            .trim_end_matches('/')
            .split('/')
            .skip(1)
            .collect::<Vec<_>>();
        if parts.len() >= 64
            || parts
                .iter()
                .any(|part| part.is_empty() || matches!(*part, "." | ".."))
        {
            return Err(invalid(tr(
                "Ordner-Elternpfad ist nicht normalisiert oder überschreitet 64 Komponenten",
                "Folder parent path is not normalized or exceeds 64 components",
            )));
        }
        return Ok(name);
    }
    #[cfg(windows)]
    if parent.is_absolute() {
        crate::path::validate_windows_file_name(&name).map_err(|e| invalid(&e.to_string()))?;
        let mut depth = 0usize;
        for component in parent.components() {
            match component {
                std::path::Component::Prefix(_) | std::path::Component::RootDir => {}
                std::path::Component::Normal(part) if !part.is_empty() => depth += 1,
                _ => {
                    return Err(invalid(tr(
                        "Ordner-Elternpfad ist nicht normalisiert oder enthält relative Komponenten",
                        "Folder parent path is not normalized or contains relative components",
                    )));
                }
            }
        }
        if depth >= 64 {
            return Err(invalid(tr(
                "Ordner-Elternpfad überschreitet 64 Komponenten",
                "Folder parent path exceeds 64 components",
            )));
        }
        return Ok(name);
    }
    Err(invalid(tr(
        "Ordneranlage benötigt einen sicheren absoluten Elternpfad und Namen",
        "Directory creation requires a safe absolute parent path and name",
    )))
}

fn invalid(message: &str) -> io::Error {
    coded_error(
        io::ErrorKind::InvalidInput,
        ErrorCode::InvalidInput,
        message,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ungueltige_ordnerabsichten_und_nicht_angezeigte_klassen_bleiben_vor_providerzugriff_gesperrt(
    ) {
        for parent in [
            "relativ",
            "/pane//unter",
            "/pane/../fremd",
            "/pane/./unter",
            "/pane/\n",
        ] {
            assert_eq!(
                crate::error_code(
                    &validate_directory_create_request(Path::new(parent), "Neu").unwrap_err()
                ),
                ErrorCode::InvalidInput
            );
        }
        let too_deep = format!("/{}", vec!["unter"; 64].join("/"));
        assert!(validate_directory_create_request(Path::new(&too_deep), "Neu").is_err());
        assert!(validate_directory_create_class(
            ProviderKind::Sftp,
            DirectoryCreateExecutionClass::BestEffort
        )
        .is_ok());
        assert_eq!(
            crate::error_code(
                &validate_directory_create_class(
                    ProviderKind::WebDav,
                    DirectoryCreateExecutionClass::Assured
                )
                .unwrap_err()
            ),
            ErrorCode::PlanDrift
        );
        assert_eq!(
            validate_directory_create_request(Path::new("/pane"), " Grüße %2F ").unwrap(),
            "Grüße %2F"
        );
    }
}
