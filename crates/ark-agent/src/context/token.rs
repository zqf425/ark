//! The one and only token estimator (design §7.1 `context/`).
//!
//! Deliberately a heuristic: the runtime must never call a tokenizer per round.
//! The point of this module is not accuracy but *centralisation* — a second
//! estimate elsewhere would make the compaction decision disagree with the
//! budget check.

use ark_contract::ContextUsage;
use ark_ports::{ModelMessage, ModelRequest, ModelRole};

/// Per-message framing overhead charged by the chat formats.
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Fixed overhead charged once per request (assistant priming).
const REQUEST_OVERHEAD_TOKENS: u64 = 3;

/// Characters per token for ASCII-heavy text.
const ASCII_CHARS_PER_TOKEN: u64 = 4;

/// CJK codepoints are roughly one token each.
const WIDE_CHARS_PER_TOKEN: u64 = 1;

/// Flat charge for one multimodal image part.
///
/// A constant, not a function of the base64 payload: vision models bill an
/// image by pixel geometry, so `estimate_text(&image.data)` would charge a
/// single 1024x1024 screenshot roughly 400K tokens and make every image turn
/// compact immediately. No dimension is declared anywhere in the contract yet,
/// so this approximates one 1024x1024 image — enough for images to count,
/// without fabricating a per-pixel model.
const IMAGE_PART_TOKENS: u64 = 1_600;

/// The one request-token estimator. `scale` is calibrated from provider usage
/// inside a turn; the default remains the historical heuristic for replay,
/// manual compaction and tests.
#[derive(Debug, Clone, Copy)]
pub struct TokenEstimator {
    scale: f64,
}

impl Default for TokenEstimator {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenEstimator {
    pub fn new() -> Self {
        Self { scale: 1.0 }
    }

    /// Apply a provider-calibrated multiplier. Non-finite values are ignored so
    /// a malformed usage sample cannot disable the context gate.
    pub fn with_scale(mut self, scale: f64) -> Self {
        if scale.is_finite() {
            self.scale = scale.clamp(0.25, 4.0);
        }
        self
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Estimate tokens for one string.
    pub fn estimate_text(&self, text: &str) -> u64 {
        self.scale_tokens(unscaled_text_tokens(text))
    }

    fn scale_tokens(&self, tokens: u64) -> u64 {
        if tokens == 0 {
            return 0;
        }
        ((tokens as f64) * self.scale).ceil().max(1.0) as u64
    }

    /// Estimate tokens for one message, including framing.
    ///
    /// Tool-call arguments and image parts are charged here because they are
    /// what actually dominates a coding session: one `write` call carries the
    /// whole file, one `bash` call the whole script, and both travel with every
    /// request. Charging only `content` under-reported real sessions by about
    /// half, so the budget never reached its own 80% threshold while the
    /// provider was already at 99% of the window.
    pub fn estimate_message(&self, message: &ModelMessage) -> u64 {
        let mut total = self.estimate_text(&message.content) + MESSAGE_OVERHEAD_TOKENS;
        if let Some(tool_call_id) = &message.tool_call_id {
            total += self.estimate_text(tool_call_id);
        }
        if let Some(name) = &message.name {
            total += self.estimate_text(name);
        }
        for call in &message.tool_calls {
            total += self.estimate_text(&call.call_id);
            total += self.estimate_text(&call.name);
            // Same compact serialisation the adapters put on the wire, so the
            // estimate and the request agree on what the call costs.
            total += self.estimate_text(&call.arguments.to_string());
        }
        total += IMAGE_PART_TOKENS * message.images.len() as u64;
        total
    }

    /// Estimate the whole request prefix, tool schemas included. Schemas are
    /// serialised compactly because they travel with every request.
    pub fn estimate_request(&self, request: &ModelRequest) -> u64 {
        let schema_costs: Vec<u64> = request.tools.iter().map(Self::tool_schema_cost).collect();
        self.estimate_request_with_schema_costs(request, &schema_costs)
    }

    /// Unscaled token cost of one tool schema.
    ///
    /// The catalogue travels with every request, so re-serialising it on each
    /// round and each compaction is pure repeat work: a caller holding a stable
    /// schema list computes this once and passes the costs to
    /// [`Self::estimate_request_with_schema_costs`]. The value is scale-free
    /// because the calibrated multiplier is applied per schema at estimate
    /// time, exactly as `estimate_text` does.
    pub fn tool_schema_cost(schema: &serde_json::Value) -> u64 {
        unscaled_text_tokens(&schema.to_string())
    }

    /// [`Self::estimate_request`] with the per-schema costs already computed.
    ///
    /// `schema_costs` must hold the costs of `request.tools` in the same order;
    /// the result is identical to `estimate_request`, so both stay one
    /// estimator rather than two disagreeing estimates.
    pub fn estimate_request_with_schema_costs(
        &self,
        request: &ModelRequest,
        schema_costs: &[u64],
    ) -> u64 {
        self.estimate_messages_with_schema_costs(&request.messages, schema_costs)
    }

    /// Same total as [`Self::estimate_request_with_schema_costs`], without
    /// requiring a cloned [`ModelRequest`].
    pub fn estimate_messages_with_schema_costs(
        &self,
        messages: &[ModelMessage],
        schema_costs: &[u64],
    ) -> u64 {
        let messages: u64 = messages.iter().map(|m| self.estimate_message(m)).sum();
        let tools: u64 = schema_costs
            .iter()
            .map(|cost| self.scale_tokens(*cost))
            .sum();
        messages + tools + REQUEST_OVERHEAD_TOKENS
    }

    /// Split one request into the mutually exclusive buckets shown by the
    /// session meter. The sum is exactly the same estimate used by compaction.
    pub fn estimate_request_breakdown_with_schema_costs(
        &self,
        request: &ModelRequest,
        schema_costs: &[u64],
    ) -> ContextUsage {
        let mut usage = ContextUsage::default();
        for message in &request.messages {
            let base = self.estimate_text(&message.content) + MESSAGE_OVERHEAD_TOKENS;
            match message.role {
                ModelRole::System => usage.system_tokens += base,
                ModelRole::Tool => usage.tool_tokens += base,
                ModelRole::User | ModelRole::Assistant => usage.message_tokens += base,
            }
            if let Some(call_id) = &message.tool_call_id {
                usage.tool_tokens += self.estimate_text(call_id);
            }
            if let Some(name) = &message.name {
                usage.tool_tokens += self.estimate_text(name);
            }
            for call in &message.tool_calls {
                usage.tool_tokens += self.estimate_text(&call.call_id);
                usage.tool_tokens += self.estimate_text(&call.name);
                usage.tool_tokens += self.estimate_text(&call.arguments.to_string());
            }
            usage.other_tokens += IMAGE_PART_TOKENS * message.images.len() as u64;
        }
        usage.tool_tokens += schema_costs
            .iter()
            .map(|cost| self.scale_tokens(*cost))
            .sum::<u64>();
        usage.other_tokens += REQUEST_OVERHEAD_TOKENS;
        usage.estimated_prompt_tokens =
            usage.system_tokens + usage.tool_tokens + usage.message_tokens + usage.other_tokens;
        usage
    }

    /// Does the request exceed `limit` tokens?
    pub fn exceeds(&self, request: &ModelRequest, limit: u64) -> bool {
        self.estimate_request(request) > limit
    }

    /// Number of trailing messages that fit inside `budget` tokens, counting
    /// from the end. Always keeps at least one message so a compacted history
    /// is never empty.
    pub fn tail_that_fits(&self, messages: &[ModelMessage], budget: u64) -> usize {
        let mut used = 0u64;
        let mut kept = 0usize;
        for message in messages.iter().rev() {
            let cost = self.estimate_message(message);
            if used + cost > budget && kept > 0 {
                break;
            }
            used += cost;
            kept += 1;
        }
        kept
    }

    /// True when the message is a system message (kept verbatim on compaction).
    pub fn is_system(message: &ModelMessage) -> bool {
        message.role == ModelRole::System
    }
}

/// Tokens one string costs before the calibrated multiplier is applied.
fn unscaled_text_tokens(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut wide = 0u64;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii.div_ceil(ASCII_CHARS_PER_TOKEN) + wide.div_ceil(WIDE_CHARS_PER_TOKEN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_ports::ToolCallRef;

    fn user(text: &str) -> ModelMessage {
        ModelMessage::user(text)
    }

    #[test]
    fn calibrated_scale_changes_text_estimates_but_not_empty_text() {
        let estimator = TokenEstimator::new().with_scale(1.5);
        assert_eq!(estimator.estimate_text(""), 0);
        assert_eq!(estimator.estimate_text("abcd"), 2);
        assert_eq!(TokenEstimator::new().with_scale(f64::NAN).scale(), 1.0);
    }

    #[test]
    fn short_text_never_estimates_zero() {
        assert_eq!(TokenEstimator::new().estimate_text("a"), 1);
        assert_eq!(TokenEstimator::new().estimate_text(""), 0);
    }

    #[test]
    fn ascii_is_four_chars_per_token() {
        assert_eq!(TokenEstimator::new().estimate_text("abcd"), 1);
        assert_eq!(TokenEstimator::new().estimate_text(&"a".repeat(9)), 3);
    }

    #[test]
    fn wide_chars_cost_about_one_token_each() {
        assert_eq!(TokenEstimator::new().estimate_text("你好世界"), 4);
    }

    #[test]
    fn message_estimate_includes_framing() {
        let estimator = TokenEstimator::new();
        assert_eq!(
            estimator.estimate_message(&user("")),
            MESSAGE_OVERHEAD_TOKENS
        );
        assert_eq!(
            estimator.estimate_message(&user("abcd")),
            MESSAGE_OVERHEAD_TOKENS + 1
        );
    }

    #[test]
    fn tool_call_id_and_name_are_counted() {
        let mut message = user("abcd");
        message.tool_call_id = Some("call_1234".to_string());
        message.name = Some("read".to_string());
        let with_fields = TokenEstimator::new().estimate_message(&message);
        let mut plain = user("abcd");
        plain.tool_call_id = None;
        plain.name = Some("read".to_string());
        assert!(with_fields > TokenEstimator::new().estimate_message(&plain));
    }

    #[test]
    fn tool_call_arguments_are_charged() {
        // A coding session's bulk is tool arguments: one `write` carries the
        // whole file, one `bash` the whole script. Charging only `content`
        // under-reported live sessions by about half, which is what kept
        // compaction from ever reaching the 80% threshold.
        let estimator = TokenEstimator::new();
        let body = "a".repeat(4_000);
        let mut message = ModelMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRef {
                call_id: "call_1".to_string(),
                name: "write".to_string(),
                arguments: serde_json::json!({ "content": body }),
            }],
        );
        let with_call = estimator.estimate_message(&message);
        assert!(
            with_call >= 1_000,
            "tool arguments must dominate the estimate, got {with_call}"
        );
        message.tool_calls.clear();
        assert_eq!(
            estimator.estimate_message(&message),
            MESSAGE_OVERHEAD_TOKENS
        );
    }

    #[test]
    fn image_parts_are_charged_flat_not_by_payload() {
        // Vision is billed by geometry, so a base64 payload must never become
        // its own token count: a 20 MB turn image would otherwise estimate as
        // hundreds of thousands of tokens and compact on every image turn.
        let estimator = TokenEstimator::new();
        let mut message = user("look");
        let text_only = estimator.estimate_message(&message);
        message.images = vec![ark_ports::ModelImage {
            mime_type: "image/png".to_string(),
            data: "A".repeat(4_000_000),
        }];
        assert_eq!(
            estimator.estimate_message(&message),
            text_only + IMAGE_PART_TOKENS
        );
    }

    #[test]
    fn request_estimate_adds_tools_and_overhead() {
        let estimator = TokenEstimator::new();
        let bare = ModelRequest {
            messages: vec![user("abcd")],
            ..Default::default()
        };
        let with_tool = ModelRequest {
            messages: vec![user("abcd")],
            tools: vec![serde_json::json!({ "name": "read" })],
            ..Default::default()
        };
        assert_eq!(
            estimator.estimate_request(&bare),
            MESSAGE_OVERHEAD_TOKENS + 1 + REQUEST_OVERHEAD_TOKENS
        );
        assert!(estimator.estimate_request(&with_tool) > estimator.estimate_request(&bare));
    }

    #[test]
    fn request_breakdown_is_exhaustive_and_matches_the_gate_estimate() {
        let mut image_user = user("inspect");
        image_user.images = vec![ark_ports::ModelImage {
            mime_type: "image/png".to_string(),
            data: "A".repeat(4_000_000),
        }];
        let assistant = ModelMessage::assistant_with_tool_calls(
            "reading",
            vec![ToolCallRef {
                call_id: "call_1".to_string(),
                name: "read".to_string(),
                arguments: serde_json::json!({ "path": "a.rs" }),
            }],
        );
        let tool = ModelMessage {
            role: ModelRole::Tool,
            content: "contents".to_string(),
            images: Vec::new(),
            tool_call_id: Some("call_1".to_string()),
            name: Some("read".to_string()),
            tool_calls: Vec::new(),
        };
        let request = ModelRequest {
            messages: vec![ModelMessage::system("rules"), image_user, assistant, tool],
            tools: vec![serde_json::json!({ "name": "read", "description": "read a file" })],
            ..Default::default()
        };
        let costs: Vec<u64> = request
            .tools
            .iter()
            .map(TokenEstimator::tool_schema_cost)
            .collect();
        for scale in [0.25, 1.0, 2.5, 4.0] {
            let estimator = TokenEstimator::new().with_scale(scale);
            let breakdown =
                estimator.estimate_request_breakdown_with_schema_costs(&request, &costs);
            assert_eq!(
                breakdown.estimated_prompt_tokens,
                estimator.estimate_request_with_schema_costs(&request, &costs)
            );
            assert_eq!(
                breakdown.estimated_prompt_tokens,
                breakdown.system_tokens
                    + breakdown.tool_tokens
                    + breakdown.message_tokens
                    + breakdown.other_tokens
            );
            assert!(breakdown.system_tokens > 0);
            assert!(breakdown.tool_tokens > 0);
            assert!(breakdown.message_tokens > 0);
            assert!(breakdown.other_tokens >= IMAGE_PART_TOKENS + REQUEST_OVERHEAD_TOKENS);
        }
    }

    #[test]
    fn cached_schema_costs_match_a_fresh_serialisation() {
        // The cached path exists only to stop re-serialising the catalogue; it
        // must not become a second estimate that disagrees with the gate.
        let request = ModelRequest {
            messages: vec![user("abcd")],
            tools: vec![
                serde_json::json!({ "name": "read", "description": "x".repeat(120) }),
                serde_json::json!({ "name": "bash", "description": "\u{5de5}\u{5177}" }),
            ],
            ..Default::default()
        };
        let costs: Vec<u64> = request
            .tools
            .iter()
            .map(TokenEstimator::tool_schema_cost)
            .collect();
        for scale in [0.25, 1.0, 2.5, 4.0] {
            let estimator = TokenEstimator::new().with_scale(scale);
            assert_eq!(
                estimator.estimate_request_with_schema_costs(&request, &costs),
                estimator.estimate_request(&request)
            );
        }
    }

    #[test]
    fn exceeds_compares_against_the_limit() {
        let estimator = TokenEstimator::new();
        let request = ModelRequest {
            messages: vec![user("abcd")],
            ..Default::default()
        };
        let estimate = estimator.estimate_request(&request);
        assert!(!estimator.exceeds(&request, estimate));
        assert!(estimator.exceeds(&request, estimate - 1));
    }

    #[test]
    fn tail_keeps_at_least_one_message() {
        let estimator = TokenEstimator::new();
        let messages = vec![user("aaaa"), user("bbbb"), user("cccc")];
        // Budget smaller than a single message still keeps one.
        assert_eq!(estimator.tail_that_fits(&messages, 0), 1);
    }

    #[test]
    fn tail_grows_with_budget() {
        let estimator = TokenEstimator::new();
        let messages: Vec<ModelMessage> = (0..5).map(|_| user(&"a".repeat(40))).collect();
        let one = estimator.estimate_message(&messages[0]);
        assert_eq!(estimator.tail_that_fits(&messages, one), 1);
        assert_eq!(estimator.tail_that_fits(&messages, one * 2), 2);
        assert_eq!(estimator.tail_that_fits(&messages, one * 100), 5);
    }

    #[test]
    fn system_detection_matches_the_role() {
        assert!(TokenEstimator::is_system(&ModelMessage::system("x")));
        assert!(!TokenEstimator::is_system(&user("x")));
    }
}
