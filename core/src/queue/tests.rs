//! Tests zu diesem Modul. Dateien teilen Fixtures und behalten ihre Testpfade.

use super::validation::is_valid_legacy_unbound_webdav_delete;
use super::*;
use crate::vfs::{CompleteDirectoryListing, ConditionalContentReplaceRequest, ProofListEntry};
use crate::{
    copy_items, Compare, FtpTransportSecurity, FtpsCertificatePin, FtpsCertificatePolicy,
    KeychainSecretReference, MetadataProfile, SftpAuthenticationReference, SftpHostKeyPin,
    SyncMode, Vfs,
};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

include!("tests/local_sync.rs");
include!("tests/provider_fixtures.rs");
include!("tests/remote_endpoints.rs");
include!("tests/enqueue_reconciliation.rs");
include!("tests/journal_transactions.rs");
include!("tests/access_rights_recovery.rs");
include!("tests/directory_streams.rs");
include!("tests/journal_migrations.rs");
include!("tests/confirmation_and_claim.rs");
include!("tests/local_file_execution.rs");
include!("tests/bidirectional_execution.rs");
include!("tests/quarantine.rs");
include!("tests/state_machine.rs");
include!("tests/strict_execution.rs");
