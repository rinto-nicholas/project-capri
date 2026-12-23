use anyhow::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

impl ChatTurn {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
    }
}

/// Abstract inference engine enabling deterministic tests of the tool-calling loop
/// without requiring GGUF model weights on disk.
pub trait InferenceEngine: Send {
    fn generate(&mut self, history: &[ChatTurn]) -> Result<String>;
}

#[cfg(feature = "llm")]
pub mod llama_backend_impl {
    use std::num::NonZeroU32;
    use std::path::PathBuf;
    use std::pin::pin;

    use anyhow::{Context, Result};
    use llama_cpp_2::context::params::LlamaContextParams;
    use llama_cpp_2::llama_backend::LlamaBackend;
    use llama_cpp_2::llama_batch::LlamaBatch;
    use llama_cpp_2::model::params::LlamaModelParams;
    use llama_cpp_2::model::{LlamaChatMessage, LlamaModel};
    use llama_cpp_2::sampling::LlamaSampler;

    use super::{ChatTurn, InferenceEngine};

    #[derive(Debug, Clone)]
    pub struct LlamaConfig {
        pub model_path: PathBuf,
        pub n_ctx: u32,
        pub n_gpu_layers: u32,
        pub max_tokens: u32,
        pub temperature: f32,
    }

    /// In-RAM `llama.cpp` inference engine backed by `mmap` GGUF loading.
    /// Dropping `LlamaCppEngine` frees the mapped model and backend cleanly.
    pub struct LlamaCppEngine {
        backend: LlamaBackend,
        model: LlamaModel,
        cfg: LlamaConfig,
    }

    impl LlamaCppEngine {
        pub fn load(cfg: LlamaConfig) -> Result<Self> {
            let backend = LlamaBackend::init()
                .context("failed to initialize llama.cpp backend")?;

            // Explicitly enable memory mapping (`use_mmap = true`) so weights live in RAM/page cache
            // directly from the portable exFAT USB GGUF file without copying to host temp storage.
            let model_params = pin!(
                LlamaModelParams::default()
                    .with_use_mmap(true)
                    .with_n_gpu_layers(cfg.n_gpu_layers)
            );

            let model = LlamaModel::load_from_file(&backend, &cfg.model_path, &model_params)
                .with_context(|| {
                    format!(
                        "failed to mmap-load GGUF model from {}",
                        cfg.model_path.display()
                    )
                })?;

            Ok(Self {
                backend,
                model,
                cfg,
            })
        }

        fn format_prompt(&self, history: &[ChatTurn]) -> Result<String> {
            if let Ok(tmpl) = self.model.chat_template(None) {
                let mut chat_msgs = Vec::with_capacity(history.len());
                for turn in history {
                    chat_msgs.push(LlamaChatMessage::new(
                        turn.role.clone(),
                        turn.content.clone(),
                    )?);
                }
                if let Ok(rendered) = self.model.apply_chat_template(&tmpl, &chat_msgs, true) {
                    return Ok(rendered);
                }
            }

            // Fallback ChatML formatting compatible with Qwen2.5 Instruct models.
            let mut prompt = String::new();
            for turn in history {
                prompt.push_str("<|im_start|>");
                prompt.push_str(&turn.role);
                prompt.push('\n');
                prompt.push_str(&turn.content);
                prompt.push_str("<|im_end|>\n");
            }
            prompt.push_str("<|im_start|>assistant\n");
            Ok(prompt)
        }
    }

    impl InferenceEngine for LlamaCppEngine {
        fn generate(&mut self, history: &[ChatTurn]) -> Result<String> {
            let ctx_params = LlamaContextParams::default()
                .with_n_ctx(NonZeroU32::new(self.cfg.n_ctx.max(512)));

            let mut ctx = self
                .model
                .new_context(&self.backend, ctx_params)
                .context("failed to create llama.cpp context")?;

            let vocab = self.model.vocab();
            let prompt = self.format_prompt(history)?;
            let tokens = vocab.tokenize(prompt.as_bytes(), true, true);

            let n_ctx = ctx.n_ctx() as usize;
            if tokens.len() >= n_ctx {
                anyhow::bail!(
                    "prompt length ({} tokens) exceeds context window ({} tokens)",
                    tokens.len(),
                    n_ctx
                );
            }

            let n_batch = (ctx.n_batch() as usize).max(1);
            let mut batch = LlamaBatch::new(n_batch, 1);
            let mut logits_idx = 0i32;

            for (chunk_idx, chunk) in tokens.chunks(n_batch).enumerate() {
                batch.clear();
                let base_pos = chunk_idx * n_batch;
                let is_last_chunk = base_pos + chunk.len() == tokens.len();
                for (i, &tok) in chunk.iter().enumerate() {
                    let is_last_token = is_last_chunk && i + 1 == chunk.len();
                    batch.add(tok, (base_pos + i) as i32, &[0], is_last_token)?;
                }
                logits_idx = batch.n_tokens() - 1;
                ctx.decode(&mut batch)
                    .context("prompt batch decode failed")?;
            }

            let mut sampler = if self.cfg.temperature <= 0.0 {
                LlamaSampler::chain_simple([LlamaSampler::greedy()])
            } else {
                LlamaSampler::chain_simple([
                    LlamaSampler::temp(self.cfg.temperature),
                    LlamaSampler::top_p(0.9, 1),
                    LlamaSampler::dist(42),
                ])
            };

            let mut output_bytes = Vec::new();
            let mut pos = tokens.len() as i32;
            let mut n_cur = 0u32;

            while n_cur < self.cfg.max_tokens && (pos as usize) < n_ctx {
                let token = sampler.sample(&ctx, logits_idx);
                sampler.accept(token);

                if vocab.is_eog(token) {
                    break;
                }

                let piece_bytes = vocab.token_to_piece(token, false, None);
                output_bytes.extend_from_slice(&piece_bytes);

                batch.clear();
                batch.add(token, pos, &[0], true)?;
                logits_idx = 0;
                ctx.decode(&mut batch)
                    .context("autoregressive decode step failed")?;

                pos += 1;
                n_cur += 1;
            }

            Ok(String::from_utf8_lossy(&output_bytes).trim().to_string())
        }
    }
}

#[cfg(feature = "llm")]
pub use llama_backend_impl::{LlamaConfig, LlamaCppEngine};
