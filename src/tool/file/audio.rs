//! 把本地音频编码后提交给配置的模型，并提供符合 Tool 契约的调用入口。

use std::path::Path;

use async_openai::types::chat::{
    ChatCompletionRequestMessageContentPartAudioArgs,
    ChatCompletionRequestMessageContentPartTextArgs, ChatCompletionRequestUserMessageArgs,
    ChatCompletionRequestUserMessageContentPart, CreateChatCompletionRequestArgs, InputAudio,
    InputAudioFormat,
};
use base64::Engine;

pub async fn analyze_audio(file_path: &str, query: &str, model: &str) -> anyhow::Result<String> {
    anyhow::ensure!(
        tokio::fs::metadata(file_path).await?.len() <= 20 * 1024 * 1024,
        "audio file exceeds 20 MB"
    );
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(tokio::fs::read(file_path).await?);
    let ext = Path::new(file_path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_lowercase();

    let format = match ext.as_str() {
        "wav" => InputAudioFormat::Wav,
        "mp3" => InputAudioFormat::Mp3,
        _ => anyhow::bail!("Unsupported audio format: .{ext}"),
    };

    let message = ChatCompletionRequestUserMessageArgs::default()
        .content(vec![
            ChatCompletionRequestUserMessageContentPart::Text(
                ChatCompletionRequestMessageContentPartTextArgs::default()
                    .text(query)
                    .build()?,
            ),
            ChatCompletionRequestUserMessageContentPart::InputAudio(
                ChatCompletionRequestMessageContentPartAudioArgs::default()
                    .input_audio(InputAudio {
                        data: encoded,
                        format,
                    })
                    .build()?,
            ),
        ])
        .build()?;
    let request = CreateChatCompletionRequestArgs::default()
        .model(model)
        .messages(vec![message.into()])
        .max_tokens(1024u32)
        .build()?;

    let client = crate::llm::client();
    let response = client.chat().create(request).await?;

    response
        .choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.content)
        .ok_or_else(|| anyhow::anyhow!("No content in audio response"))
}

pub struct ReadAudioTool {
    pub model: String,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct AudioArgs {
    file_path: String,
    query: String,
}
#[async_trait::async_trait]
impl crate::tool::tool::Tool for ReadAudioTool {
    fn name(&self) -> &str {
        "read_audio"
    }
    fn description(&self) -> &str {
        "Analyze a WAV or MP3 file using the configured audio-capable model."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(AudioArgs)).expect("schema")
    }
    async fn execute(
        &self,
        args: &str,
        _: &crate::agent::ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: AudioArgs = serde_json::from_str(args)?;
        analyze_audio(&args.file_path, &args.query, &self.model).await
    }
}
