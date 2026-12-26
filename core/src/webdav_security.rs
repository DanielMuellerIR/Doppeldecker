//! Schreibgeschützte DAV-Sicherheitsbeobachtungen ohne ACL- oder Owner-Abbildung.
//!
//! HTTP-Antwort, Ressourcenstatus und Property-Status bleiben getrennt. Auch ein
//! erfolgreicher, leerer DAV:acl-Wert belegt hier keine vollständige leere ACL.
//! Werte werden nur über ihren kanonischen Digest gebunden; Principal-URLs und
//! andere möglicherweise vertrauliche XML-Inhalte gehören nicht ins Manifest.

use crate::i18n::tr;
use std::io;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WebDavPropertyObservation {
    Missing,
    Unavailable { status: u16 },
    Observed { empty: bool, digest: [u8; 32] },
}

impl WebDavPropertyObservation {
    pub fn validate(&self) -> io::Result<()> {
        if let Self::Unavailable { status } = self {
            if !(100..=599).contains(status) || *status == 200 {
                return Err(invalid(tr(
                    "Ungültiger DAV-Property-Status",
                    "Invalid DAV property status",
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebDavSecurityObservation {
    /// Providergebundener Namensraum, keine URL oder numerische Identitätsdomäne.
    pub namespace: [u8; 32],
    pub query_status: u16,
    /// Ausschließlich ein ausdrücklich gelieferter DAV:response/DAV:status.
    pub resource_status: Option<u16>,
    pub acl: WebDavPropertyObservation,
    pub owner: WebDavPropertyObservation,
}

impl WebDavSecurityObservation {
    pub fn validate(&self) -> io::Result<()> {
        if self.namespace == [0; 32] {
            return Err(invalid(tr(
                "DAV-Sicherheitsbeobachtung benötigt einen Namensraum",
                "The DAV security observation requires a namespace",
            )));
        }
        if !matches!(self.query_status, 207 | 403 | 404 | 405 | 501) {
            return Err(invalid(tr(
                "Ungültiger HTTP-Status der DAV-Sicherheitsabfrage",
                "Invalid HTTP status for the DAV security query",
            )));
        }
        self.acl.validate()?;
        self.owner.validate()?;
        let properties_missing = self.acl == WebDavPropertyObservation::Missing
            && self.owner == WebDavPropertyObservation::Missing;
        if self.query_status != 207 && (self.resource_status.is_some() || !properties_missing) {
            return Err(invalid(tr(
                "HTTP-Abfragefehler darf keine DAV-Ressourcenwerte enthalten",
                "A failed HTTP query must not contain DAV resource values",
            )));
        }
        if let Some(status) = self.resource_status {
            if !(100..=599).contains(&status)
                || (!(200..=299).contains(&status) && !properties_missing)
            {
                return Err(invalid(tr(
                    "DAV-Ressourcenstatus widerspricht den Property-Werten",
                    "The DAV resource status conflicts with the property values",
                )));
            }
        }
        Ok(())
    }

    pub fn acl_reason(&self) -> &'static str {
        self.reason(&self.acl, true)
    }

    pub fn owner_reason(&self) -> &'static str {
        self.reason(&self.owner, false)
    }

    fn reason(&self, property: &WebDavPropertyObservation, acl: bool) -> &'static str {
        match self.query_status {
            403 => {
                return tr(
                    "HTTP-Zugriff auf die DAV-Sicherheitsabfrage wurde verweigert",
                    "HTTP access to the DAV security query was denied",
                )
            }
            404 => {
                return tr(
                    "Die HTTP-DAV-Sicherheitsabfrage ist nicht verfügbar (404)",
                    "The HTTP DAV security query is unavailable (404)",
                )
            }
            405 => {
                return tr(
                    "Die HTTP-Methode der DAV-Sicherheitsabfrage wird nicht unterstützt (405)",
                    "The HTTP method for the DAV security query is unsupported (405)",
                )
            }
            501 => {
                return tr(
                    "Die HTTP-DAV-Sicherheitsabfrage ist nicht implementiert (501)",
                    "The HTTP DAV security query is not implemented (501)",
                )
            }
            _ => {}
        }
        if let Some(status) = self.resource_status {
            if !(200..=299).contains(&status) {
                return match status {
                    403 => tr("Zugriff auf die DAV-Ressource wurde verweigert (Ressourcenstatus 403)", "Access to the DAV resource was denied (resource status 403)"),
                    404 => tr("Die DAV-Ressource wurde als nicht vorhanden gemeldet (Ressourcenstatus 404)", "The DAV resource was reported missing (resource status 404)"),
                    _ => tr("Die DAV-Ressource meldet einen nicht erfolgreichen Ressourcenstatus", "The DAV resource returned a failure status"),
                };
            }
        }
        match property {
            WebDavPropertyObservation::Missing => tr("Die angefragte DAV-Sicherheitsproperty wurde nicht zurückgegeben", "The requested DAV security property was not returned"),
            WebDavPropertyObservation::Unavailable { status: 403 } => tr("Die DAV-Sicherheitsproperty ist wegen fehlender Berechtigung nicht lesbar (Property-Status 403)", "The DAV security property cannot be read because permission is missing (property status 403)"),
            WebDavPropertyObservation::Unavailable { status: 404 } => tr("Die DAV-Sicherheitsproperty wird nicht bereitgestellt (Property-Status 404)", "The DAV security property is not provided (property status 404)"),
            WebDavPropertyObservation::Unavailable { .. } => tr("Die DAV-Sicherheitsproperty liefert bei diesem Property-Status keinen modellierten Wert", "The DAV security property provides no modeled value for this property status"),
            WebDavPropertyObservation::Observed { .. } if acl => tr("Der DAV:acl-Wert wurde nur opak beobachtet; eine vollständige übertragbare ACL ist nicht modelliert", "The DAV:acl value was observed as opaque. A complete, transferable ACL is not modeled"),
            WebDavPropertyObservation::Observed { .. } => tr("Der DAV:owner-Wert wurde nur opak beobachtet; eine Zuordnung zu numerischen UID/GID ist nicht modelliert", "The DAV:owner value was observed as opaque. Mapping to numeric UID/GID is not modeled"),
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
