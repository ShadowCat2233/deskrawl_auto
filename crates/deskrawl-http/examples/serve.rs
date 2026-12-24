//! 手动验收用：在 `127.0.0.1` 上启动本机服务并打印端口与令牌。
//!
//! 用法：`cargo run -p deskrawl-http --example serve -- --port 38417`

use std::error::Error;

use deskrawl_http::{DEFAULT_PORT, Server, ServerConfig};

fn parse_port() -> Result<u16, Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let mut port = DEFAULT_PORT;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                let value = args.next().ok_or("--port 需要一个端口号")?;
                port = value.parse()?;
            }
            other => return Err(format!("未知参数：{other}").into()),
        }
    }
    Ok(port)
}

fn main() -> Result<(), Box<dyn Error>> {
    let port = parse_port()?;
    let bound = Server::bind(ServerConfig {
        port,
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })?;
    println!("port={}", bound.local_port());
    println!("token={}", bound.token());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(bound.serve())?;
    println!("服务已退出");
    Ok(())
}
