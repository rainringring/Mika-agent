//! 初始化 Windows 桌面程序。这里加载配置、打开本地存储，并向 Tauri 注册命令。

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app_launch;
mod browser;
mod commands;
mod host_shell;
mod model_connection;
mod storage;
mod verification;

use anyhow::Context;
use browser::open_message_link;
use commands::{Desktop, snapshot};
use mika::tool::mcp::server;
use std::{fs, path::Path};
use tauri::{Manager, WebviewWindowBuilder};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--mcp-server") {
        let name = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing MCP server name"))?;
        return tauri::async_runtime::block_on(server::serve(&name));
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let directory = app
                .path()
                .app_config_dir()
                .context("无法定位应用配置目录")?;
            let config_error = load_configuration(&directory).is_err();
            let store = match storage::Store::open(directory.clone()) {
                Ok(store) => store,
                Err(error) if cfg!(debug_assertions) && unavailable_directory(&error) => {
                    storage::Store::open(
                        Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/desktop-data"),
                    )?
                }
                Err(error) => return Err(error.into()),
            };
            app.manage(Desktop::new(directory, config_error, store)?);

            let window = &app.config().app.windows[0];
            let mut builder = WebviewWindowBuilder::from_config(app.handle(), window)?;
            if cfg!(debug_assertions) {
                let executable = std::env::current_exe()?;
                let data = executable
                    .parent()
                    .context("无法定位构建目录")?
                    .join("desktop-webview");
                fs::create_dir_all(&data).context("无法创建开发版 WebView 数据目录")?;
                builder = builder.data_directory(data);
            }
            builder
                .build()
                .context("无法启动桌面窗口，请检查 Microsoft Edge WebView2 Runtime")?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            commands::sessions::choose_workspace,
            commands::chat::send_turn,
            commands::chat::supplement_turn,
            commands::chat::stop_turn,
            commands::chat::cancel_pending_turn,
            commands::chat::confirm_turn,
            commands::sessions::new_session,
            commands::sessions::open_session,
            commands::sessions::delete_session,
            commands::preferences::save_features,
            commands::preferences::save_model_connection,
            commands::preferences::save_session_preferences,
            commands::preferences::choose_skills_directory,
            commands::workspace::choose_attachments,
            commands::workspace::remove_attachment,
            commands::workspace::undo_file_operation,
            commands::workspace::open_artifact_directory,
            open_message_link
        ])
        .run(tauri::generate_context!())?;
    Ok(())
}

fn unavailable_directory(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
        || error
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code)
            .is_some_and(|code| {
                matches!(
                    code,
                    rusqlite::ErrorCode::CannotOpen | rusqlite::ErrorCode::ReadOnly
                )
            })
}

fn load_configuration(directory: &Path) -> anyhow::Result<()> {
    let local = directory.join(".env");
    if local.is_file() {
        dotenvy::from_path(local)?;
    } else if cfg!(debug_assertions) {
        let developer = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.env");
        if developer.is_file() {
            dotenvy::from_path(developer)?;
        }
    }
    Ok(())
}
