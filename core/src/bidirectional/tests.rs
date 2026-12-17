//! Tests zu diesem Modul. Dateien teilen Fixtures und behalten ihre Testpfade.

use super::*;

include!("tests/fixtures.rs");
include!("tests/durability_and_bindings.rs");
include!("tests/provider_and_baseline.rs");
include!("tests/journal_recovery.rs");
include!("tests/projection.rs");
include!("tests/type_swaps.rs");
include!("tests/conflict_resolution.rs");
include!("tests/rollback.rs");
include!("tests/strict_execution.rs");
