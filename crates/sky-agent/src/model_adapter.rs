//! Bridge from `sky-model`'s low-level `ChatModel` to the agent's
//! `AgentModel` boundary. Keeps prompt construction in `sky-agent` and HTTP /
//! sidecar concerns in `sky-model`.

use crate::agent::AgentModel;
use serde_json::Value;
use sky_core::SkyError;
use sky_model::{ChatMessage, ChatModel, ChatRequest, ResponseFormat};
use sky_platform::Frame;
use std::sync::Arc;
use std::time::Duration;

pub struct ChatModelAdapter {
    model: Arc<dyn ChatModel>,
    timeout: Duration,
}

impl ChatModelAdapter {
    pub fn new(model: Arc<dyn ChatModel>) -> Self {
        Self {
            model,
            timeout: Duration::from_secs(120),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl AgentModel for ChatModelAdapter {
    fn complete(
        &self,
        system: &str,
        user: &str,
        image: Option<&Frame>,
        schema: Option<&Value>,
        max_tokens: u32,
        cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<String, SkyError> {
        let mut messages = vec![ChatMessage::system(system)];
        if let Some(frame) = image {
            messages.push(ChatMessage::user_with_image(user, frame.base64_data_url()));
        } else {
            messages.push(ChatMessage::user(user));
        }
        let mut req = ChatRequest::new(messages)
            .max_tokens(max_tokens)
            .stream(true)
            .timeout(self.timeout);
        // LFM3-VL uses its native grounding JSON array template for pointing;
        // generic json_schema grammar yields out-of-range coordinates for that
        // point array. Object action schemas still use constrained decoding.
        let is_lfm = self.model.model_name().to_lowercase().contains("lfm");
        let is_point_schema =
            schema.is_some_and(|s| s.get("type").and_then(Value::as_str) == Some("array"));
        let supports_schema = !(is_lfm && is_point_schema);
        if let Some(schema) = schema {
            if supports_schema {
                req = req.response_format(ResponseFormat::json_schema("sky_reply", schema.clone()));
            }
        }
        let response = self.model.chat(&req, cancel, &mut |_| {})?;
        Ok(response.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_model::{ChatResponse, FakeChatModel, FakeReply};
    use sky_platform::Frame;

    struct NamedModel {
        name: &'static str,
        inner: Arc<FakeChatModel>,
    }

    impl ChatModel for NamedModel {
        fn model_name(&self) -> &str {
            self.name
        }

        fn chat(
            &self,
            request: &ChatRequest,
            cancel: &(dyn Fn() -> bool + Send + Sync),
            on_delta: &mut dyn FnMut(&str),
        ) -> Result<ChatResponse, SkyError> {
            self.inner.chat(request, cancel, on_delta)
        }
    }

    #[test]
    fn adapter_skips_generic_schema_for_lfm_models_only() {
        let fake = Arc::new(FakeChatModel::new(vec![FakeReply::text(
            "[{\"point_2d\":[250,750]}]",
        )]));
        let model = Arc::new(NamedModel {
            name: "LFM3-VL-2B",
            inner: fake.clone(),
        });
        let adapter = ChatModelAdapter::new(model);
        let frame = Frame::solid(2, 2, [1, 2, 3, 255]);
        let schema = sky_core::point_json_schema();
        let out = adapter
            .complete("system", "point", Some(&frame), Some(&schema), 80, &|| {
                false
            })
            .unwrap();
        assert_eq!(out, "[{\"point_2d\":[250,750]}]");
        let reqs = fake.requests();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].response_format.is_none());
        // Retry path still works without a generic schema.
        fake.push_reply(FakeReply::text("[10, 20]"));
        let out = adapter
            .complete("system", "point", Some(&frame), Some(&schema), 80, &|| {
                false
            })
            .unwrap();
        assert_eq!(out, "[10, 20]");
        assert!(fake.requests()[1].response_format.is_none());

        // Object action schema for LFM still uses constrained decoding.
        fake.push_reply(FakeReply::text(
            "{\"answer\":\"ok\",\"steps\":[{\"action\":\"wait\",\"seconds\":0}]}",
        ));
        let action_schema = sky_core::action_json_schema();
        let _ = adapter
            .complete(
                "system",
                "click",
                Some(&frame),
                Some(&action_schema),
                700,
                &|| false,
            )
            .unwrap();
        assert!(matches!(
            fake.requests()[2].response_format,
            Some(ResponseFormat::JsonSchema { .. })
        ));
    }

    #[test]
    fn adapter_sends_image_data_url_schema_and_returns_text() {
        let fake = Arc::new(FakeChatModel::new(vec![FakeReply::text("[10, 20]")]));
        let adapter = ChatModelAdapter::new(fake.clone());
        let frame = Frame::solid(2, 2, [1, 2, 3, 255]);
        let schema = serde_json::json!({"type": "array"});
        let out = adapter
            .complete("system", "point", Some(&frame), Some(&schema), 80, &|| {
                false
            })
            .unwrap();
        assert_eq!(out, "[10, 20]");
        let reqs = fake.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].max_tokens, 80);
        assert!(reqs[0].stream);
        assert_eq!(reqs[0].temperature, 0.0);
        assert!(!reqs[0].enable_thinking);
        assert!(matches!(
            reqs[0].response_format,
            Some(ResponseFormat::JsonSchema { .. })
        ));
        let image = reqs[0].messages[1]
            .content
            .iter()
            .find_map(|p| match p {
                sky_model::ContentPart::ImageUrl { image_url } => Some(image_url.url.clone()),
                _ => None,
            })
            .unwrap();
        assert!(image.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn adapter_propagates_errors_and_cancellation() {
        let fake = Arc::new(FakeChatModel::new(vec![FakeReply::error("offline")]));
        let adapter = ChatModelAdapter::new(fake);
        let err = adapter
            .complete("s", "u", None, None, 10, &|| false)
            .unwrap_err();
        assert!(matches!(err, SkyError::Backend(_)));
        let err = adapter
            .complete("s", "u", None, None, 10, &|| true)
            .unwrap_err();
        assert!(matches!(err, SkyError::Cancelled));
    }
}
