//! unitypackage 解包结构探针

use mmd_engine::model::unitypackage_probe_api as api;

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            eprintln!("用法: package_probe <包路径>");
            std::process::exit(2);
        }
    };
    match api::describe(&path) {
        Ok(text) => println!("{}", text),
        Err(e) => {
            eprintln!("失败: {}", e);
            std::process::exit(1);
        }
    }
}
