fn main() {
    let commands = tauri_build::AppManifest::new().commands(&[
        "snapshot",
        "choose_workspace",
        "send_turn",
        "confirm_turn",
        "new_session",
        "open_session",
        "delete_session",
        "save_features",
        "choose_skills_directory",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(commands))
        .expect("failed to configure desktop permissions");
}
