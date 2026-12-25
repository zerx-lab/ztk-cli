//! o200k_base token counts, as `countTokens` in `shape/shape.ts`.

/// Special tokens count as ordinary text. The table loads on the first call.
pub fn count_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    bpe_openai::o200k_base().count(text)
}
