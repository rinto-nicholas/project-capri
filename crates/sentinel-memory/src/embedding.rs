use sentinel_proto::EMBEDDING_DIM;

use crate::error::MemoryError;

/// Computes a deterministic, L2-normalized 384-dimensional feature-hashing vector
/// for `text`. Zero external files or host temp caches are required, and output
/// is bit-reproducible across Windows 11 and Arch Linux.
pub fn embed_text_384(text: &str) -> Vec<f32> {
    let mut vec = vec![0.0_f32; EMBEDDING_DIM];
    let normalized: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();

    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    if tokens.is_empty() {
        vec[0] = 1.0;
        return vec;
    }

    // Word unigrams (higher weight) + bigrams
    for (idx, token) in tokens.iter().enumerate() {
        accumulate_feature(&mut vec, token.as_bytes(), 2.0);
        if idx + 1 < tokens.len() {
            let bigram = format!("{}_{}", token, tokens[idx + 1]);
            accumulate_feature(&mut vec, bigram.as_bytes(), 1.5);
        }

        // Character 3-grams for morphological / partial-word matching
        let bytes = token.as_bytes();
        if bytes.len() >= 3 {
            for win in bytes.windows(3) {
                accumulate_feature(&mut vec, win, 0.75);
            }
        }
    }

    // L2 normalize so cosine / L2 distance in sqlite-vec behaves cleanly
    let norm_sq: f32 = vec.iter().map(|x| x * x).sum();
    if norm_sq > 0.0 {
        let inv_norm = 1.0 / norm_sq.sqrt();
        for x in &mut vec {
            *x *= inv_norm;
        }
    } else {
        vec[0] = 1.0;
    }

    vec
}

fn accumulate_feature(vec: &mut [f32], feature: &[u8], weight: f32) {
    let h1 = fnv1a_64(feature);
    let h2 = fnv1a_64_salted(feature, 0x9e37_79b9_7f4a_7c15);
    let bucket = (h1 as usize) % EMBEDDING_DIM;
    let sign = if (h2 & 1) == 0 { 1.0 } else { -1.0 };
    vec[bucket] += sign * weight;
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn fnv1a_64_salted(bytes: &[u8], salt: u64) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ salt;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Validates that an embedding has exactly 384 finite `f32` dimensions.
pub fn validate_embedding(embedding: &[f32]) -> Result<(), MemoryError> {
    if embedding.len() != EMBEDDING_DIM {
        return Err(MemoryError::InvalidEmbeddingDimension {
            expected: EMBEDDING_DIM,
            actual: embedding.len(),
        });
    }
    for (index, &val) in embedding.iter().enumerate() {
        if !val.is_finite() {
            return Err(MemoryError::NonFiniteEmbedding { index });
        }
    }
    Ok(())
}
