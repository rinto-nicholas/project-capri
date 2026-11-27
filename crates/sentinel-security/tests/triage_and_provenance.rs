use std::path::Path;

use sentinel_security::{
    audit_running_processes, extract_static_features, is_suspicious_execution_path,
    parse_pacman_qo_output, shannon_entropy, HeuristicRiskScorer, ProvenanceVerdict, RiskScorer,
};

#[test]
fn computes_shannon_entropy_bounds() {
    let zeros = vec![0u8; 4096];
    assert!(shannon_entropy(&zeros) < 0.001);

    let uniform: Vec<u8> = (0..=255).cycle().take(4096).collect();
    let ent = shannon_entropy(&uniform);
    assert!((ent - 8.0).abs() < 0.01, "expected ~8.0, got {ent}");
}

#[test]
fn flags_high_risk_execution_directories_and_parses_pacman_output() {
    assert!(is_suspicious_execution_path(Path::new(
        r"C:\Users\Alice\AppData\Local\Temp\dropper.exe"
    ))
    .is_some());
    assert!(is_suspicious_execution_path(Path::new(
        r"C:\Users\Alice\Downloads\installer.exe"
    ))
    .is_some());
    assert!(is_suspicious_execution_path(Path::new("/tmp/payload")).is_some());
    assert!(is_suspicious_execution_path(Path::new("/dev/shm/x")).is_some());
    assert!(is_suspicious_execution_path(Path::new("/usr/bin/alacritty")).is_none());
    assert!(is_suspicious_execution_path(Path::new(
        r"C:\Windows\System32\notepad.exe"
    ))
    .is_none());

    assert_eq!(
        parse_pacman_qo_output("/usr/bin/bash is owned by bash 5.2.037-1\n"),
        Some("bash 5.2.037-1".to_string())
    );
    assert_eq!(parse_pacman_qo_output("error: No package owns /tmp/foo"), None);
}

#[test]
fn parses_current_test_binary_headers_and_scores_risk() {
    let exe = std::env::current_exe().expect("current test executable");
    let bytes = std::fs::read(&exe).expect("read test binary");
    let features = extract_static_features(&bytes).expect("parse PE or ELF");

    if cfg!(target_os = "windows") {
        assert_eq!(features.format, "PE");
    } else if cfg!(target_os = "linux") {
        assert_eq!(features.format, "ELF");
    }
    assert!(features.section_count > 0);
    assert_eq!(features.sha256.len(), 64);

    let scorer = HeuristicRiskScorer;
    let trusted = ProvenanceVerdict {
        verified: true,
        suspicious_path: false,
        path_flag_reason: None,
        authority: "test".to_string(),
        reason: "signed".to_string(),
    };
    let untrusted_temp = ProvenanceVerdict {
        verified: false,
        suspicious_path: true,
        path_flag_reason: Some("executed from /tmp".to_string()),
        authority: "test".to_string(),
        reason: "unsigned".to_string(),
    };

    assert!(scorer.score(&features, &untrusted_temp) > scorer.score(&features, &trusted));
}

#[test]
fn audits_live_os_processes_without_error() {
    let report = audit_running_processes(false, None).expect("audit live processes");
    assert!(report.total_processes_scanned > 0);
    assert!(report.unique_binaries_analyzed > 0);
}
