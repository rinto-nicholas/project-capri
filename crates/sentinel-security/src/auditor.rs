use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sentinel_memory::{current_os_tag, now_utc_ms, MemoryStore, SecurityBaseline};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::error::SecurityError;
use crate::provenance::{verify_process_provenance, ProvenanceVerdict};
use crate::static_triage::{
    extract_static_features, HeuristicRiskScorer, RiskScorer, StaticFeatures,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessAuditVerdict {
    pub pid: u32,
    pub app_name: String,
    pub exe_path: String,
    pub provenance: ProvenanceVerdict,
    pub static_features: Option<StaticFeatures>,
    pub risk_score: f64,
    pub flagged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub total_processes_scanned: usize,
    pub unique_binaries_analyzed: usize,
    pub flagged_count: usize,
    pub verdicts: Vec<ProcessAuditVerdict>,
}

struct CachedAnalysis {
    provenance: ProvenanceVerdict,
    static_features: Option<StaticFeatures>,
    risk_score: f64,
}

/// Runs Tier 1 provenance + Tier 2 static PE/ELF triage over all active OS processes,
/// caching per-executable analysis and optionally persisting `security_baselines` into `MemoryStore`.
pub fn audit_running_processes(
    only_unverified: bool,
    store: Option<&mut MemoryStore>,
) -> Result<AuditReport, SecurityError> {
    audit_running_processes_with_scorer(only_unverified, store, &HeuristicRiskScorer)
}

pub fn audit_running_processes_with_scorer(
    only_unverified: bool,
    mut store: Option<&mut MemoryStore>,
    scorer: &dyn RiskScorer,
) -> Result<AuditReport, SecurityError> {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );

    let mut cache: HashMap<PathBuf, CachedAnalysis> = HashMap::new();
    let mut verdicts = Vec::new();
    let mut total_scanned = 0usize;
    let now = now_utc_ms();
    let os_tag = current_os_tag();

    for (pid, proc_info) in sys.processes() {
        total_scanned += 1;
        let app_name = proc_info.name().to_string_lossy().to_string();
        let Some(exe_path) = proc_info.exe() else {
            continue;
        };
        let exe_buf = exe_path.to_path_buf();

        if !cache.contains_key(&exe_buf) {
            let analysis = analyze_executable_file(&exe_buf, scorer);
            if let (Some(ref mut mem), Some(ref features)) = (&mut store, &analysis.static_features)
            {
                let baseline = SecurityBaseline {
                    exe_sha256: features.sha256.clone(),
                    app_name: app_name.clone(),
                    exe_path: exe_buf.to_string_lossy().to_string(),
                    os_source: os_tag.to_string(),
                    provenance_verified: analysis.provenance.verified,
                    provenance_reason: analysis.provenance.reason.clone(),
                    risk_score: analysis.risk_score,
                    max_section_entropy: features.max_section_entropy,
                    suspicious_import_count: features.suspicious_import_count as u32,
                    last_seen_at: now,
                    updated_at: now,
                };
                mem.upsert_security_baseline(&baseline)?;
            }
            cache.insert(exe_buf.clone(), analysis);
        }

        let cached = &cache[&exe_buf];
        let flagged = !cached.provenance.verified
            || cached.provenance.suspicious_path
            || cached.risk_score >= 0.45;

        if only_unverified && cached.provenance.verified && !cached.provenance.suspicious_path {
            continue;
        }

        verdicts.push(ProcessAuditVerdict {
            pid: pid.as_u32(),
            app_name,
            exe_path: exe_buf.to_string_lossy().to_string(),
            provenance: cached.provenance.clone(),
            static_features: cached.static_features.clone(),
            risk_score: cached.risk_score,
            flagged,
        });
    }

    verdicts.sort_by(|a, b| {
        b.risk_score
            .partial_cmp(&a.risk_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.pid.cmp(&b.pid))
    });

    let flagged_count = verdicts.iter().filter(|v| v.flagged).count();

    Ok(AuditReport {
        total_processes_scanned: total_scanned,
        unique_binaries_analyzed: cache.len(),
        flagged_count,
        verdicts,
    })
}

fn analyze_executable_file(exe_path: &Path, scorer: &dyn RiskScorer) -> CachedAnalysis {
    let provenance = verify_process_provenance(exe_path);

    let (static_features, risk_score) = match std::fs::read(exe_path) {
        Ok(bytes) => match extract_static_features(&bytes) {
            Ok(features) => {
                let score = scorer.score(&features, &provenance);
                (Some(features), score)
            }
            Err(_) => (None, if provenance.verified { 0.0 } else { 0.40 }),
        },
        Err(_) => (None, if provenance.verified { 0.05 } else { 0.35 }),
    };

    CachedAnalysis {
        provenance,
        static_features,
        risk_score,
    }
}
