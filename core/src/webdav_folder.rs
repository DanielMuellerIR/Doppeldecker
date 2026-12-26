//! Eine gewöhnliche Ordneraddition verwendet keine künstliche Collection und
//! folglich auch kein rekursives DELETE zum Aufräumen einer Capability-Probe.

use super::interactive_namespace::{
    check_deadline, directory_chain, drift, read_children, PREPARATION_LIMIT,
};
use super::*;
use crate::directory_create::{
    directory_create_contract, validate_directory_create_request, DirectoryCreateExecutionClass,
    DirectoryCreateReport,
};
use crate::i18n::{is_en, tr};
use std::time::Instant;

impl WebDavVfs {
    pub(crate) fn create_interactive_directory(
        &self,
        parent: &Path,
        name: &str,
    ) -> io::Result<DirectoryCreateReport> {
        let name = validate_directory_create_request(parent, name)?;
        validate_name(&name)?;
        let components = virtual_components(parent)?;
        let (binding, _) = self.bind_mutation(
            parent,
            |_| true,
            tr(
                "WebDAV-Ordneranlage benötigt eine Sitzung",
                "WebDAV directory creation requires a session",
            ),
        )?;
        let deadline = Instant::now() + PREPARATION_LIMIT;
        let parents = directory_chain(&binding, &components, deadline)?;
        self.create_bound_directory(parent, &name, &binding, &parents, deadline, &mut || Ok(()))
            .map(|(report, _)| report)
    }

    pub(super) fn create_bound_directory(
        &self,
        parent: &Path,
        name: &str,
        binding: &BoundWebDavMutation,
        parents: &[WebDavResourceIdentity],
        deadline: Instant,
        before_mutation: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<(DirectoryCreateReport, Option<WebDavResourceIdentity>)> {
        let name = validate_directory_create_request(parent, name)?;
        validate_name(&name)?;
        let destination = parent.join(&name);
        let components = virtual_components(parent)?;
        let remote_parent = map_virtual_path(&binding.session.identity.canonical_root, parent)?;
        let remote = join_server_path(&remote_parent, &name);
        if directory_chain(binding, &components, deadline)? != parents {
            return Err(drift(tr(
                "WebDAV-Elternkette änderte sich vor der Ordneranlage",
                "The WebDAV parent chain changed before directory creation",
            )));
        }
        let before_children = read_children(binding, &remote_parent, deadline)?;
        if before_children
            .iter()
            .any(|entry| crate::remote_rename::names_may_collide(&entry.entry.name, &name))
        {
            return Err(coded_error(io::ErrorKind::AlreadyExists, ErrorCode::AlreadyExists, tr("Ein möglicherweise gleichwertiger Ordnername ist bereits vorhanden; nichts angelegt", "A potentially equivalent directory name already exists. Nothing was created")));
        }
        if directory_chain(binding, &components, deadline)? != parents {
            return Err(drift(tr(
                "WebDAV-Elternkette änderte sich während der Vorbereitung",
                "The WebDAV parent chain changed during preparation",
            )));
        }
        self.ensure_mutation_binding_current(binding)?;
        check_deadline(deadline)?;
        before_mutation()?;
        check_deadline(deadline)?;
        self.ensure_mutation_binding_current(binding)?;
        // Der eine gewünschte MKCOL verwendet frische Elternprüfungen. Es gibt
        // keine Gegenprobe und keinen zweiten mutierenden Versuch bei Antwortverlust.
        let response = with_parent_condition(
            authenticated(
                binding.session.http.mutation_client.request(
                    custom_method(b"MKCOL")?,
                    resource_url(&binding.session.identity.origin, &remote)?,
                ),
                &binding.session.http,
            ),
            &binding.session.identity.origin,
            parents,
            &remote,
            WebDavRequestClass::OrdinaryCollection,
        )?
        .header(IF_NONE_MATCH, "*")
        .timeout(TLS_IO_TIMEOUT)
        .send()
        .map_err(|error| unclear(&destination, http_error(error)))?;
        let status = response.status();
        if status != StatusCode::CREATED {
            // Die fachliche Ablehnung wird nur nach einer lesenden Zustandsprüfung
            // als solche gemeldet. Andere Antworten könnten eine Wirkung verdecken.
            if matches!(
                status,
                StatusCode::PRECONDITION_FAILED
                    | StatusCode::METHOD_NOT_ALLOWED
                    | StatusCode::CONFLICT
            ) {
                let deadline = Instant::now() + PREPARATION_LIMIT;
                self.ensure_mutation_binding_current(binding)
                    .map_err(|error| unclear(&destination, error))?;
                let fresh = directory_chain(binding, &components, deadline)
                    .map_err(|error| unclear(&destination, error))?;
                let children = read_children(binding, &remote_parent, deadline)
                    .map_err(|error| unclear(&destination, error))?;
                if fresh != parents {
                    return Err(drift(tr("WebDAV-Elternbedingungen wurden beim Anlegen abgelehnt; Elternbestand neu laden", "WebDAV parent conditions were rejected during creation. Reload the parent listing")));
                }
                if children
                    .iter()
                    .any(|entry| crate::remote_rename::names_may_collide(&entry.entry.name, &name))
                {
                    return Err(coded_error(
                        io::ErrorKind::AlreadyExists,
                        ErrorCode::AlreadyExists,
                        tr(
                            "Späte WebDAV-Namenskollision; vorhandenen Eintrag erhalten",
                            "A late WebDAV name collision occurred. The existing entry was kept",
                        ),
                    ));
                }
                return Err(coded_error(
                    io::ErrorKind::Unsupported,
                    ErrorCode::Unsupported,
                    if is_en() {
                        format!("The WebDAV server rejected conditional directory creation with HTTP {}. No new name is visible", status.as_u16())
                    } else {
                        format!("WebDAV-Server lehnte die bedingte Ordneranlage mit HTTP {} ab; kein neuer Name sichtbar", status.as_u16())
                    },
                ));
            }
            return Err(unclear(
                &destination,
                if is_en() {
                    format!("Creation response HTTP {}", status.as_u16())
                } else {
                    format!("Anlegeantwort HTTP {}", status.as_u16())
                },
            ));
        }
        let created_etag = if response.headers().contains_key(ETAG) {
            Some(
                require_strong_etag(response.headers(), "WebDAV-MKCOL")
                    .map_err(|error| unclear(&destination, error))?,
            )
        } else {
            None
        };
        let readback = (|| {
            let deadline = Instant::now() + PREPARATION_LIMIT;
            self.ensure_mutation_binding_current(binding)?;
            let proof = stat_proof_in_session(&binding.session, &remote)?;
            if !proof.entry.is_dir || proof.entry.is_file || proof.entry.is_symlink {
                return Err(invalid(tr(
                    "WebDAV-MKCOL-Readback ist keine echte Collection",
                    "WebDAV MKCOL readback is not a real collection",
                )));
            }
            if let Some(expected) = &created_etag {
                if proof.provider_token.as_deref() != Some(expected.as_bytes()) {
                    return Err(invalid(tr(
                        "WebDAV-MKCOL-Readback besitzt eine andere ETag als die Anlegeantwort",
                        "WebDAV MKCOL readback has a different ETag from the creation response",
                    )));
                }
            }
            if !read_children(binding, &remote, deadline)?.is_empty() {
                return Err(invalid(tr(
                    "Die angelegte WebDAV-Collection ist beim Readback nicht leer",
                    "The new WebDAV collection is not empty on readback",
                )));
            }
            let children = read_children(binding, &remote_parent, deadline)?;
            let matching = children
                .iter()
                .filter(|child| crate::remote_rename::names_may_collide(&child.entry.name, &name))
                .collect::<Vec<_>>();
            if matching.len() != 1
                || matching[0].entry.name != name
                || !matching[0].entry.is_dir
                || matching[0].entry.is_symlink
                || matching[0].provider_token != proof.provider_token
            {
                return Err(invalid(tr(
                    "WebDAV-Elternreadback bestätigt den neuen Namen und Typ nicht eindeutig",
                    "The WebDAV parent readback does not uniquely confirm the new name and type",
                )));
            }
            let unchanged = children
                .into_iter()
                .filter(|child| child.entry.name != name)
                .collect::<Vec<_>>();
            if namespace_facts(&unchanged)? != namespace_facts(&before_children)? {
                return Err(drift(tr(
                    "WebDAV-Elternreadback enthält mehr als den eigenen neuen Ordner",
                    "The WebDAV parent readback shows changes beyond the newly created directory",
                )));
            }
            let observed_parents = directory_chain(binding, &components, deadline)?;
            if observed_parents.len() != parents.len()
                || observed_parents.is_empty()
                || observed_parents[..observed_parents.len() - 1] != parents[..parents.len() - 1]
                || observed_parents.last().map(|parent| &parent.remote)
                    != parents.last().map(|parent| &parent.remote)
            {
                return Err(drift(tr(
                    "WebDAV-Vorfahren änderten sich nach der Ordneranlage",
                    "WebDAV ancestors changed after directory creation",
                )));
            }
            // Die eigene Kindanlage darf die Inhaltsversion des unmittelbaren
            // Elternordners ändern. Erst der exakte übrige Bestand erlaubt diesen
            // neuen Token; Vorfahren und die anschließende Prüfung bleiben gebunden.
            let fresh = stat_proof_in_session(&binding.session, &remote)?;
            if !fresh.entry.is_dir
                || fresh.entry.is_symlink
                || fresh.provider_token != proof.provider_token
            {
                return Err(drift(tr(
                    "WebDAV-Collection änderte sich im abschließenden Readback",
                    "The WebDAV collection changed during final readback",
                )));
            }
            if directory_chain(binding, &components, deadline)? != observed_parents {
                return Err(drift(tr(
                    "WebDAV-Elternversion änderte sich während des Anlagereadbacks",
                    "The WebDAV parent version changed during creation readback",
                )));
            }
            let identity = proof
                .provider_token
                .map(|token| {
                    let etag = String::from_utf8(token).map_err(|_| {
                        invalid(tr("Ungültiger Collectiontoken", "Invalid collection token"))
                    })?;
                    validate_strong_etag(&etag)?;
                    Ok::<_, io::Error>(WebDavResourceIdentity {
                        remote: remote.clone(),
                        etag: Some(etag),
                    })
                })
                .transpose()?;
            self.ensure_mutation_binding_current(binding)?;
            Ok(identity)
        })();
        let identity = readback.map_err(|error| unclear(&destination, error))?;
        let mut limitations = directory_create_contract(crate::ProviderKind::WebDav).limitations;
        if created_etag.is_none() {
            limitations.push(tr("Die Anlegeantwort enthielt keine ETag; Name, leere Collection und Elternbestand wurden unabhängig zurückgelesen, ohne direkten Identitätsvergleich mit der Antwort.", "The creation response contained no ETag. The name, empty collection and parent listings were read back independently, without a direct identity comparison to the response.").into());
        }
        Ok((
            DirectoryCreateReport {
                path: destination,
                execution_class: DirectoryCreateExecutionClass::BestEffort,
                limitations,
            },
            identity,
        ))
    }
}

fn namespace_facts(entries: &[ProofListEntry]) -> io::Result<Vec<Vec<u8>>> {
    let mut facts = entries
        .iter()
        .map(|entry| {
            serde_json::to_vec(&(
                &entry.raw_name,
                entry.safely_decoded,
                &entry.entry,
                &entry.provider_token,
            ))
            .map_err(io::Error::other)
        })
        .collect::<io::Result<Vec<_>>>()?;
    facts.sort();
    Ok(facts)
}

fn unclear(path: &Path, error: impl std::fmt::Display) -> io::Error {
    let error = coded_error(
        io::ErrorKind::Other,
        ErrorCode::OutcomeUnclear,
        if is_en() {
            format!("The outcome of WebDAV directory creation is unclear: {error}. Do not retry or remove anything automatically. Check for the new directory at {}", path.display())
        } else {
            format!("WebDAV-Ordneranlage hat einen unklaren Ausgang: {error}. Nicht automatisch wiederholen oder entfernen; möglichen neuen Ordner prüfen: {}", path.display())
        },
    );
    crate::error::with_recovery_context(error, &[], &[path])
}
