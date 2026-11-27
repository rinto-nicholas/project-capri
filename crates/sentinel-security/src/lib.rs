//! Dual-tier cross-OS process provenance and static PE/ELF security auditor.

pub mod auditor;
pub mod entropy;
pub mod error;
pub mod provenance;
pub mod static_triage;

pub use auditor::{
    audit_running_processes, audit_running_processes_with_scorer, AuditReport, ProcessAuditVerdict,
};
pub use entropy::{sha256_hex, shannon_entropy};
pub use error::SecurityError;
pub use provenance::{
    is_suspicious_execution_path, parse_pacman_qo_output, verify_process_provenance,
    ProvenanceVerdict,
};
pub use static_triage::{
    extract_static_features, HeuristicRiskScorer, RiskScorer, SectionEntropy, StaticFeatures,
    HIGH_ENTROPY_THRESHOLD,
};
