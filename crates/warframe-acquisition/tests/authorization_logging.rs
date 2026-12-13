//! A failed authorization scan logs one warning, which Copy diagnostics carries into bug reports.
//! Issue #37's report had that line, yet needed a live session to answer two questions it could
//! have answered: did the scan read the whole game, and did it see a login response it could not
//! pair. The line must never carry a credential.

mod common;

use common::{CAPTURE_SERIAL, ProtonMemory, install_capture_logger};
use warframe_acquisition::{AcquisitionError, AuthorizationScanner, GameProcess};

const UNREADABLE_LEN: usize = 1024 * 1024;

fn failed_scan_warning(resident: &[u8]) -> (AcquisitionError, String) {
    let lines = install_capture_logger();
    lines.lock().expect("lock").clear();
    let mut heap = vec![0_u8; 64 * 1024];
    heap[4096..4096 + resident.len()].copy_from_slice(resident);
    let memory = ProtonMemory {
        heap,
        unreadable_len: UNREADABLE_LEN,
    };

    let error = AuthorizationScanner::new(4096)
        .scan(&memory, &GameProcess::new(7))
        .unwrap_err();

    let warning = lines
        .lock()
        .expect("lock")
        .iter()
        .find(|line| line.starts_with("WARN authorization scan:"))
        .cloned()
        .expect("a failed scan logs a warning");
    (error, warning)
}

#[test]
fn a_failed_scan_reports_its_coverage_without_the_credential() {
    let _serial = CAPTURE_SERIAL.lock().expect("serial lock");

    let (error, warning) = failed_scan_warning(
        b"?accountId=00112233445566778899aabb&nonce=123456789012345678&ct=synthetic",
    );

    assert_eq!(error, AcquisitionError::AuthorizationUnconfirmed);
    assert!(warning.contains("coverage_complete=true"), "{warning}");
    assert!(
        warning.contains(&format!("skipped_bytes={UNREADABLE_LEN}")),
        "{warning}"
    );
    assert!(!warning.contains("00112233445566778899aabb"), "{warning}");
    assert!(!warning.contains("123456789012345678"), "{warning}");
}

#[test]
fn a_failed_scan_counts_the_login_nonce_fields_it_could_not_pair() {
    let _serial = CAPTURE_SERIAL.lock().expect("serial lock");

    let (error, warning) = failed_scan_warning(
        br#"{"Nonce":987654321012345678,"HUB":"https://arbiter.warframe.com/api/"}"#,
    );

    assert_eq!(error, AcquisitionError::AuthorizationNotFound);
    assert!(warning.contains("nonce_fields=1"), "{warning}");
    assert!(!warning.contains("987654321012345678"), "{warning}");
}
