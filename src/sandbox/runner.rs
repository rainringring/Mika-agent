//! 把 Python 常驻运行器源码嵌入 Rust 程序，供启动容器时写入临时运行目录。

pub const RUNNER_PY: &str = include_str!("runner.py");
