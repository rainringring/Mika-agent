//! 为 Tauri 生成桌面命令清单与权限元数据，并让构建系统跟踪 WebView 资源的变动。

fn main() {
    println!("cargo:rerun-if-changed=ui");
    let commands = tauri_build::AppManifest::new().commands(&[
        "snapshot",
        "choose_workspace",
        "send_turn",
        "supplement_turn",
        "stop_turn",
        "cancel_pending_turn",
        "confirm_turn",
        "new_session",
        "open_session",
        "delete_session",
        "save_features",
        "save_model_connection",
        "save_session_preferences",
        "choose_skills_directory",
        "choose_attachments",
        "remove_attachment",
        "undo_file_operation",
        "open_artifact_directory",
        "open_message_link",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(commands))
        .expect("failed to configure desktop permissions");
}
