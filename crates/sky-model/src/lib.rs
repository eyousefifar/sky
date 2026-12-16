//! `sky-model` — local llama.cpp server supervisor, OpenAI-compatible chat
//! provider (streaming, vision, JSON-schema constrained), model download helper
//! and deterministic fakes.

pub mod download;
pub mod http;
pub mod provider;
pub mod server;

pub use download::{
    cache_dir, download_file, download_model, download_stream, manifest_for, model_path,
    model_path_in, DownloadManifest, ManifestFile,
};
pub use http::{free_loopback_port, http_get, validate_loopback_url};
pub use provider::{
    strip_think_blocks, ChatMessage, ChatModel, ChatRequest, ChatResponse, ContentPart,
    FakeChatModel, FakeReply, ImageUrl, LocalChatModel, ResponseFormat, Role,
};
pub use server::{
    find_llama_server, model_installed, server_args, LlamaServer, LlamaServerConfig, LoadedModel,
    MetadataVerification, ModelService, ModelState, VramWaitOutcome,
};
