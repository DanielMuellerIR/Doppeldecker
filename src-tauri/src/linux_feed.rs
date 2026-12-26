use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use reqwest::{redirect, Client, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::Duration;

const FEED: &str =
    "https://github.com/DanielMuellerIR/Doppeldecker/releases/download/linux-stable/linux-feed.json";
const DOWNLOAD_BASE: &str = "https://github.com/DanielMuellerIR/Doppeldecker/releases/download";
const MAX_FEED: usize = 32 * 1024;
const MAX_PACKAGE: usize = 512 * 1024 * 1024;

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    product: String,
    arch: String,
    version: String,
    notes: String,
    packages: std::collections::BTreeMap<String, Package>,
}

#[derive(Deserialize)]
struct Package {
    url: String,
    size: usize,
    sha256: String,
    signature: String,
}

pub(crate) struct Offer {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub signature: String,
    pub target: &'static str,
    pub size: usize,
    pub sha256: String,
}

fn version_parts(value: &str) -> Option<[u64; 3]> {
    let parts: [&str; 3] = value.split('.').collect::<Vec<_>>().try_into().ok()?;
    let mut result = [0; 3];
    for (number, part) in result.iter_mut().zip(parts) {
        *number = part.parse().ok()?;
        if number.to_string() != part {
            return None;
        }
    }
    Some(result)
}

fn minisign_text(encoded: &str) -> Result<String, String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

fn verify(bytes: &[u8], signature: &str, key: &str) -> Result<(), String> {
    let key = PublicKey::decode(&minisign_text(key)?).map_err(|error| error.to_string())?;
    let signature =
        Signature::decode(&minisign_text(signature)?).map_err(|error| error.to_string())?;
    key.verify(bytes, &signature, false)
        .map_err(|error| error.to_string())
}

fn trusted_download(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

fn client() -> Result<Client, String> {
    // Dieselbe TLS-Implementierung wie der mitgelieferte Tauri-Updater.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && trusted_download(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Untrusted update redirect")
            }
        }))
        .build()
        .map_err(|error| error.to_string())
}

async fn get(
    url: &str,
    limit: usize,
    timeout: Duration,
    progress: impl Fn(usize),
) -> Result<Vec<u8>, String> {
    let mut response = client()?
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err("Update exceeds declared size".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if chunk.len() > limit - bytes.len() {
            return Err("Update exceeds declared size".into());
        }
        bytes.extend_from_slice(&chunk);
        progress(bytes.len());
    }
    Ok(bytes)
}

fn parse_offer(
    raw: &[u8],
    key: &str,
    current: &str,
    package: &str,
) -> Result<Option<Offer>, String> {
    let envelope: Envelope = serde_json::from_slice(raw).map_err(|error| error.to_string())?;
    verify(envelope.payload.as_bytes(), &envelope.signature, key)?;
    let mut manifest: Manifest =
        serde_json::from_str(&envelope.payload).map_err(|error| error.to_string())?;
    let candidate = version_parts(&manifest.version).ok_or_else(|| {
        doppeldecker_core::i18n::tr(
            "Ungültige signierte Versionsnummer",
            "Invalid signed version number",
        )
    })?;
    let installed = version_parts(current).ok_or_else(|| {
        doppeldecker_core::i18n::tr(
            "Ungültige installierte Versionsnummer",
            "Invalid installed version number",
        )
    })?;
    if manifest.schema != 1
        || manifest.product != "doppeldecker"
        || manifest.arch != "x86_64"
        || manifest.notes.len() > 12_000
    {
        return Err(doppeldecker_core::i18n::tr(
            "Der signierte Feed gehört nicht zu diesem Produkt",
            "The signed feed does not belong to this product",
        )
        .into());
    }
    let entry = manifest.packages.remove(package).ok_or_else(|| {
        doppeldecker_core::i18n::tr(
            "Pakettyp fehlt im signierten Feed",
            "Package type missing in signed feed",
        )
    })?;
    let (extension, target) = match package {
        "appimage" => ("AppImage", "linux-x86_64-appimage"),
        "deb" => ("deb", "linux-x86_64-deb"),
        _ => {
            return Err(
                doppeldecker_core::i18n::tr("Unbekannter Pakettyp", "Unknown package type").into(),
            )
        }
    };
    let expected = format!(
        "{DOWNLOAD_BASE}/v{0}/Doppeldecker_{0}_amd64.{extension}",
        manifest.version
    );
    if entry.url != expected
        || entry.size == 0
        || entry.size > MAX_PACKAGE
        || entry.sha256.len() != 64
        || !entry
            .sha256
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(doppeldecker_core::i18n::tr(
            "Ungültige signierte Paketdaten",
            "Invalid signed package metadata",
        )
        .into());
    }
    Ok((candidate > installed).then_some(Offer {
        version: manifest.version,
        notes: manifest.notes,
        url: entry.url,
        signature: entry.signature,
        size: entry.size,
        sha256: entry.sha256,
        target,
    }))
}

pub(crate) async fn check(
    key: &str,
    current: &str,
    package: &str,
) -> Result<Option<Offer>, String> {
    let raw = get(FEED, MAX_FEED, Duration::from_secs(30), |_| {}).await?;
    parse_offer(&raw, key, current, package)
}

impl Offer {
    pub(crate) fn tauri_feed_url(&self) -> String {
        format!("{DOWNLOAD_BASE}/v{}/linux-updates.json", self.version)
    }

    pub(crate) async fn download(
        &self,
        key: &str,
        progress: impl Fn(usize, usize),
    ) -> Result<Vec<u8>, String> {
        let bytes = get(&self.url, self.size, Duration::from_secs(600), |bytes| {
            progress(bytes, self.size)
        })
        .await?;
        if bytes.len() != self.size || format!("{:x}", Sha256::digest(&bytes)) != self.sha256 {
            return Err(doppeldecker_core::i18n::tr(
                "Download entspricht nicht der signierten Größe und Prüfsumme",
                "Download does not match the signed size and checksum",
            )
            .into());
        }
        verify(&bytes, &self.signature, key)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHN5bnRoZXRpYyB0ZXN0IGtleQpSV1RYUlF1cUtoM1FBZlB1cDZGQ09sUkFlcXV1OENRT0hNUGsrdHowN01hN2xJWEluWmlEWmpCSAo=";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25lZCB0ZXN0IGZpeHR1cmUKUlVUWFJRdXFLaDNRQWZhWFpKT3hpSGNtR1JiZmh2QU5MbXVYc1FuUnIvSU5IbFBzYUdlZGM2a2tUOVFEbnA0S29IZGE3cDlSVnBIZVJYbWtQOWFkbms3bU1KWmhqdGRTTlFVPQp0cnVzdGVkIGNvbW1lbnQ6IHN5bnRoZXRpYyBmZWVkIGZpeHR1cmUKU3BjbmRVbk5zc2Y4YjIvOE9ha01lWkl5OU8yK1libFRiVVEyOStwdmQrVFc4N3Y1eCtLeWtFRnZ6NzFBM280ZmFHZWpyQnpsMHZoTjVkWVZxM1NpQUE9PQo=";
    const PAYLOAD: &str = r#"{"arch":"x86_64","notes":"Fixture","packages":{"appimage":{"sha256":"ab87282bca35205c3c102076e513a7cc5ca475c0923f2e4a21b7f25987e7a1bf","signature":"dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25lZCB0ZXN0IGZpeHR1cmUKUlVUWFJRdXFLaDNRQWU1R3pkYVJtaEJObE5XWW5VOGt5WnZtSDVXNERlVWl6dkNscHYyZDd6eVdTY25BWEhRTjRFdS95aWdSc0xJY1N0QzQ4M2FmalFiN25OdEJtam5GV0FjPQp0cnVzdGVkIGNvbW1lbnQ6IHN5bnRoZXRpYyBmZWVkIGZpeHR1cmUKQ0tpSytPenNWLzhuRnZDQjBrUi94OG9BL2h4V3BuVFRPWGZrdEdUNW1oL0hGWlRzcG5VL3luWjVYM0gzUDlzNS8vQ2QyckVmcWhlUlRFVlEyMG5xQWc9PQo=","size":18,"url":"https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v2.0.0/Doppeldecker_2.0.0_amd64.AppImage"},"deb":{"sha256":"ab87282bca35205c3c102076e513a7cc5ca475c0923f2e4a21b7f25987e7a1bf","signature":"dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25lZCB0ZXN0IGZpeHR1cmUKUlVUWFJRdXFLaDNRQWU1R3pkYVJtaEJObE5XWW5VOGt5WnZtSDVXNERlVWl6dkNscHYyZDd6eVdTY25BWEhRTjRFdS95aWdSc0xJY1N0QzQ4M2FmalFiN25OdEJtam5GV0FjPQp0cnVzdGVkIGNvbW1lbnQ6IHN5bnRoZXRpYyBmZWVkIGZpeHR1cmUKQ0tpSytPenNWLzhuRnZDQjBrUi94OG9BL2h4V3BuVFRPWGZrdEdUNW1oL0hGWlRzcG5VL3luWjVYM0gzUDlzNS8vQ2QyckVmcWhlUlRFVlEyMG5xQWc9PQo=","size":18,"url":"https://github.com/DanielMuellerIR/Doppeldecker/releases/download/v2.0.0/Doppeldecker_2.0.0_amd64.deb"}},"product":"doppeldecker","schema":1,"version":"2.0.0"}"#;

    #[test]
    fn signed_manifest_binds_payload_version_and_package() {
        let raw = serde_json::to_vec(&serde_json::json!({
            "payload": PAYLOAD, "signature": SIGNATURE,
        }))
        .unwrap();

        let appimage = parse_offer(&raw, PUBLIC_KEY, "1.0.0", "appimage")
            .unwrap()
            .unwrap();
        let deb = parse_offer(&raw, PUBLIC_KEY, "1.0.0", "deb")
            .unwrap()
            .unwrap();
        assert_eq!(appimage.target, "linux-x86_64-appimage");
        assert_eq!(deb.target, "linux-x86_64-deb");
        assert!(deb.url.ends_with(".deb"));
        assert!(parse_offer(&raw, PUBLIC_KEY, "2.1.0", "deb")
            .unwrap()
            .is_none());
        let modified =
            serde_json::json!({"payload": format!("{PAYLOAD} "), "signature": SIGNATURE});
        assert!(parse_offer(modified.to_string().as_bytes(), PUBLIC_KEY, "1.0.0", "deb").is_err());
    }
}
