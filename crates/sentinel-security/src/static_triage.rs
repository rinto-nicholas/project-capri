use goblin::Object;
use serde::{Deserialize, Serialize};

use crate::entropy::{sha256_hex, shannon_entropy};
use crate::error::SecurityError;
use crate::provenance::ProvenanceVerdict;

pub const HIGH_ENTROPY_THRESHOLD: f64 = 7.20;

const SUSPICIOUS_PE_IMPORTS: &[&str] = &[
    "VirtualAllocEx",
    "WriteProcessMemory",
    "CreateRemoteThread",
    "NtUnmapViewOfSection",
    "QueueUserAPC",
    "SetWindowsHookEx",
    "URLDownloadToFile",
    "WinExec",
    "IsDebuggerPresent",
    "AdjustTokenPrivileges",
    "CryptEncrypt",
];

const SUSPICIOUS_ELF_SYMBOLS: &[&str] = &[
    "ptrace",
    "memfd_create",
    "process_vm_writev",
    "dlopen",
    "mprotect",
    "execve",
    "prctl",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionEntropy {
    pub name: String,
    pub size_bytes: u64,
    pub entropy: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StaticFeatures {
    pub format: String,
    pub is_64_bit: bool,
    pub section_count: usize,
    pub max_section_entropy: f64,
    pub high_entropy_sections: Vec<SectionEntropy>,
    pub suspicious_import_count: usize,
    pub suspicious_imports: Vec<String>,
    pub binary_size_bytes: u64,
    pub sha256: String,
}

/// Scoring hook allowing drop-in replacement with an ONNX Runtime (`ort`) classifier
/// while keeping a fast deterministic heuristic scorer as the Phase 2 default.
pub trait RiskScorer: Send + Sync {
    fn score(&self, features: &StaticFeatures, provenance: &ProvenanceVerdict) -> f64;
}

/// Deterministic heuristic scorer (`0.0..=1.0`) combining Tier 1 provenance
/// and Tier 2 static PE/ELF entropy + import signals.
#[derive(Debug, Default, Clone, Copy)]
pub struct HeuristicRiskScorer;

impl RiskScorer for HeuristicRiskScorer {
    fn score(&self, features: &StaticFeatures, provenance: &ProvenanceVerdict) -> f64 {
        let mut risk = 0.0_f64;

        if !provenance.verified {
            risk += 0.30;
        }
        if provenance.suspicious_path {
            risk += 0.35;
        }
        if features.max_section_entropy >= 7.60 {
            risk += 0.25;
        } else if features.max_section_entropy >= HIGH_ENTROPY_THRESHOLD {
            risk += 0.15;
        }

        let import_risk = (features.suspicious_import_count as f64 * 0.05).min(0.20);
        risk += import_risk;

        risk.clamp(0.0, 1.0)
    }
}

/// Parses PE (Windows) or ELF (Linux) headers via `goblin` and extracts static
/// section entropy, suspicious imports, and SHA-256 identity.
pub fn extract_static_features(bytes: &[u8]) -> Result<StaticFeatures, SecurityError> {
    let sha256 = sha256_hex(bytes);
    let binary_size_bytes = bytes.len() as u64;

    match Object::parse(bytes)? {
        Object::PE(pe) => {
            let mut max_entropy = 0.0_f64;
            let mut high_entropy_sections = Vec::new();

            for section in &pe.sections {
                let start = section.pointer_to_raw_data as usize;
                let size = section.size_of_raw_data as usize;
                let end = start.saturating_add(size);
                if size == 0 || end > bytes.len() {
                    continue;
                }
                let entropy = shannon_entropy(&bytes[start..end]);
                if entropy > max_entropy {
                    max_entropy = entropy;
                }
                if entropy >= HIGH_ENTROPY_THRESHOLD {
                    let name = String::from_utf8_lossy(&section.name)
                        .trim_end_matches('\0')
                        .to_string();
                    high_entropy_sections.push(SectionEntropy {
                        name,
                        size_bytes: size as u64,
                        entropy,
                    });
                }
            }

            let mut suspicious_imports = Vec::new();
            for imp in &pe.imports {
                let sym = imp.name.as_ref();
                if SUSPICIOUS_PE_IMPORTS
                    .iter()
                    .any(|needle| sym.contains(needle))
                    && !suspicious_imports.iter().any(|existing| existing == sym)
                {
                    suspicious_imports.push(sym.to_string());
                }
            }

            Ok(StaticFeatures {
                format: "PE".to_string(),
                is_64_bit: pe.is_64,
                section_count: pe.sections.len(),
                max_section_entropy: max_entropy,
                high_entropy_sections,
                suspicious_import_count: suspicious_imports.len(),
                suspicious_imports,
                binary_size_bytes,
                sha256,
            })
        }
        Object::Elf(elf) => {
            let mut max_entropy = 0.0_f64;
            let mut high_entropy_sections = Vec::new();

            for sh in &elf.section_headers {
                // Skip SHT_NOBITS (e.g., .bss) which occupy 0 bytes on disk
                if sh.sh_type == goblin::elf::section_header::SHT_NOBITS || sh.sh_size == 0 {
                    continue;
                }
                let start = sh.sh_offset as usize;
                let size = sh.sh_size as usize;
                let end = start.saturating_add(size);
                if end > bytes.len() {
                    continue;
                }
                let entropy = shannon_entropy(&bytes[start..end]);
                if entropy > max_entropy {
                    max_entropy = entropy;
                }
                if entropy >= HIGH_ENTROPY_THRESHOLD {
                    let name = elf
                        .shdr_strtab
                        .get_at(sh.sh_name)
                        .unwrap_or("<unnamed>")
                        .to_string();
                    high_entropy_sections.push(SectionEntropy {
                        name,
                        size_bytes: size as u64,
                        entropy,
                    });
                }
            }

            let mut suspicious_imports = Vec::new();
            for sym in &elf.dynsyms {
                if let Some(name) = elf.dynstrtab.get_at(sym.st_name) {
                    if SUSPICIOUS_ELF_SYMBOLS.contains(&name)
                        && !suspicious_imports.iter().any(|existing| existing == name)
                    {
                        suspicious_imports.push(name.to_string());
                    }
                }
            }

            Ok(StaticFeatures {
                format: "ELF".to_string(),
                is_64_bit: elf.is_64,
                section_count: elf.section_headers.len(),
                max_section_entropy: max_entropy,
                high_entropy_sections,
                suspicious_import_count: suspicious_imports.len(),
                suspicious_imports,
                binary_size_bytes,
                sha256,
            })
        }
        _ => Ok(StaticFeatures {
            format: "Unknown".to_string(),
            is_64_bit: false,
            section_count: 0,
            max_section_entropy: shannon_entropy(bytes),
            high_entropy_sections: Vec::new(),
            suspicious_import_count: 0,
            suspicious_imports: Vec::new(),
            binary_size_bytes,
            sha256,
        }),
    }
}
