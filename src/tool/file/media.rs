//! 根据媒体文件扩展名选择图像或音频分析，并检查相关模型能力是否配置。

use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    agent::ExecutionContext,
    tool::{audio::analyze_audio, file_read, tool::Tool},
};

pub struct ReadMediaTool {
    pub audio_model: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ReadMediaArgs {
    file_path: String,
    query: String,
}

#[async_trait::async_trait]
impl Tool for ReadMediaTool {
    fn name(&self) -> &str {
        "read_media"
    }

    fn description(&self) -> &str {
        if self.audio_model.is_some() {
            "Read text from a PDF or answer a question about WAV or MP3 audio."
        } else {
            "Read the text layer of a PDF so you can answer a question about it."
        }
    }

    fn parameters(&self) -> Value {
        schemars::schema_for!(ReadMediaArgs).to_value()
    }

    async fn execute(&self, args_json: &str, _: &ExecutionContext) -> anyhow::Result<String> {
        let args: ReadMediaArgs = serde_json::from_str(args_json)?;
        let extension = Path::new(&args.file_path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "pdf" => {
                tokio::task::spawn_blocking(move || {
                    file_read::execute::read(&file_read::r#impl::ReadFileArgs {
                        file_path: args.file_path,
                        start_line: 1,
                        end_line: -1,
                    })
                })
                .await?
            }
            "wav" | "mp3" => {
                let model = self.audio_model.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("configure AUDIO_MODEL to analyze audio files")
                })?;
                analyze_audio(&args.file_path, &args.query, model).await
            }
            _ => anyhow::bail!("unsupported media format: {extension}"),
        }
    }
}
