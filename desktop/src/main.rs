#![cfg_attr(windows, windows_subsystem = "windows")]

mod commands;
mod storage;

use ai_agent::tool::mcp::server;
use anyhow::Context;
use commands::{
    Desktop, choose_skills_directory, choose_workspace, confirm_turn, delete_session, new_session,
    open_session, save_features, send_turn, snapshot,
};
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
            choose_workspace,
            send_turn,
            confirm_turn,
            new_session,
            open_session,
            delete_session,
            save_features,
            choose_skills_directory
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
