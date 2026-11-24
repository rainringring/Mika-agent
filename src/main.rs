//! 终端程序入口，加载环境变量和日志配置，再将命令行参数交给终端运行模块。

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::WARN)
        .init();
    mika::terminal::run(std::env::args().skip(1).collect()).await
}
