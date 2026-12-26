//! Bewusster Queueabschluss einer bestehenden Neuordner-DACL nach frischem Readback.
use crate::i18n::tr;
use crate::{OperationQueue, ProviderEndpoint, QueueOperation, QueueState};
use std::io;

/// Erkennt ausschließlich den frisch geprüften Zustand an. Diese Funktion
/// wiederholt keinen SET und entfernt oder restauriert keine entfernte Datei.
pub fn acknowledge_created_directory_dacl_outcome(
    queue: &OperationQueue,
    operation_id: &str,
    target: &ProviderEndpoint,
    possible_effect_reviewed: bool,
) -> io::Result<()> {
    if !possible_effect_reviewed {
        return Err(crate::coded_error(
            io::ErrorKind::PermissionDenied,
            crate::ErrorCode::ConfirmationMismatch,
            tr(
                "Der mögliche Ausgang der Neuordner-DACL wurde nicht ausdrücklich geprüft und bestätigt",
                "The possible DACL outcome for the new directory has not been explicitly reviewed and confirmed",
            ),
        ));
    }
    let snapshot = queue.snapshot();
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.operation_id == operation_id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr("Queueeintrag fehlt", "Queue entry is missing"),
            )
        })?;
    if !matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
        || !entry.created_directory_dacl_recovery
    {
        return Err(crate::coded_error(
            io::ErrorKind::InvalidInput,
            crate::ErrorCode::ReplanRequired,
            tr(
                "Der Queueeintrag besitzt keine beendete offene Neuordner-DACL-Recovery",
                "The queue entry has no pending DACL recovery for a finished new directory operation",
            ),
        ));
    }
    let QueueOperation::ContentSync {
        target: expected, ..
    } = &entry.operation
    else {
        return Err(crate::coded_error(
            io::ErrorKind::InvalidInput,
            crate::ErrorCode::ReplanRequired,
            tr(
                "Neuordner-DACL-Recovery benötigt den ursprünglichen Inhaltssync",
                "New directory DACL recovery requires the original content sync",
            ),
        ));
    };
    if !matches!(
        expected.as_ref(),
        crate::BidirectionalQueueEndpoint::Smb { .. }
    ) || !target.matches_queue_endpoint(expected)
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Zielprofil oder Zielroot änderte sich seit dem gespeicherten Inhaltssync",
            "Target profile or root changed since the content sync was saved",
        )));
    }
    // Owner und Prozesssperre bleiben bis zum Queuecheckpoint gehalten. Auch ein
    // Prepared-Absturz benötigt diesen Weg, obwohl sein Wirkungsbericht leer ist.
    let (owner, _process_lock, config) = queue.ftps_owner(Some(operation_id))?;
    let (vfs, root) = target.file_context()?;
    let identity = vfs.root_identity(&root)?;
    let binding = target.content_sync_endpoint_binding(&identity)?;
    let crate::EndpointBinding::Smb(endpoint) = binding else {
        return Err(crate::real_mode::plan_drift(tr(
            "Neuordner-DACL-Recovery benötigt den frisch gebundenen SMB-Namespace",
            "New directory DACL recovery requires a freshly bound SMB namespace",
        )));
    };
    let acknowledgement = crate::created_directory_dacl_registry::acknowledge(
        &owner,
        vfs.as_ref(),
        &root,
        endpoint.account_digest,
        &config,
    )?;
    commit_acknowledgement(
        queue,
        operation_id,
        &entry.created_directory_dacl_report,
        &acknowledgement,
    )
}

pub(crate) fn commit_acknowledgement(
    queue: &OperationQueue,
    operation_id: &str,
    previous: &crate::created_directory_dacl::CreatedDirectoryDaclReport,
    acknowledgement: &crate::created_directory_dacl_registry::Acknowledgement,
) -> io::Result<()> {
    // Der Einzelbeleg enthält nach Retirement nicht mehr alle früheren Wirkungen.
    // Auch ein fehlgeschlagener Queuecommit muss den frisch aufgelösten Gesamtstand
    // melden: bestätigte frühere Objekte bleiben, erkannte Vorherzustände entfallen.
    let mut report = previous.clone();
    report.reconcile(&acknowledgement.resolved, &acknowledgement.report);
    queue
        .commit_created_directory_dacl_acknowledgement(
            operation_id,
            &acknowledgement.report,
            &acknowledgement.paths,
            &acknowledgement.resolved,
        )
        .map_err(|error| crate::error::with_created_directory_dacl_report(error, &report))
}
