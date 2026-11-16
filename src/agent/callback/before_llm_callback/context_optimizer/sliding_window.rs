use std::collections::HashSet;

use async_openai::types::chat::PredictionContent::Content;

use crate::{
    agent::{
        ContentItem, ExecutionContext,
        llm_request::{BeforeLlmCallback, LlmRequest},
    },
    callback::context_optimizer::{count_tokens, find_safe_start},
};

pub struct SlidingWindow {
    pub model: String,
    pub token_threshold: usize,
    pub window_size: usize,
}

#[async_trait::async_trait]
impl BeforeLlmCallback for SlidingWindow {
    async fn call(&self, _context: &mut ExecutionContext, request: &mut LlmRequest) {
        let before = count_tokens(&self.model, request);
        if before < self.token_threshold {
            return;
        }

        if request.contents.len() <= self.window_size {
            return;
        }

        let user_idx = request.contents.iter().position(|item| {
            matches!(item, ContentItem::Message { role, .. }
        if role == "user")
        });
        let Some(user_idx) = user_idx else { return };

        tracing::info!(
            "SlidingWindow: {before} tokens >= threshold {}, trimming to last {} items",
            self.token_threshold,
            self.window_size
        );

        //let preserved = request.contents[..=user_idx].to_vec();

        // let mut remaining = request.contents[user_idx + 1..].to_vec();
        // if remaining.len() > self.window_size {
        //     let cut = remaining.len() - self.window_size;
        //     remaining = remaining.split_off(cut);
        // }

        let start = find_safe_start(&request.contents, request.contents.len() - self.window_size);
        let start = start.max(user_idx + 1);
        //let remaining = request.contents[start..].to_vec();

        request.contents.drain(user_idx + 1..start);
        let after = count_tokens(&self.model, request);
        tracing::info!(
            "SlidingWindow: after trim, {after} tokens ({} items kept)",
            request.contents.len()
        );
    }
}
