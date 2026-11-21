fn main() {
    println!("cargo:rerun-if-changed=ui");
    let commands = tauri_build::AppManifest::new().commands(&[
        "snapshot",
        "choose_workspace",
        "send_turn",
        "stop_turn",
        "cancel_pending_turn",
        "confirm_turn",
        "new_session",
        "open_session",
        "delete_session",
        "save_features",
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
