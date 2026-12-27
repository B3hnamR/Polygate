use std::{env, fs, path::Path};
mod bridge_lock;
fn main() {
    bridge_lock::enforce();
    #[cfg(feature = "desktop")]
    tauri_build::build();
    let root = Path::new("../dist");
    println!("cargo:rerun-if-changed=../dist");
    assert!(root.join("index.html").exists(), "Run the UI build first");
    let mut files = Vec::new();
    for dir in [root.to_path_buf(), root.join("assets")] {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if !entry.file_type().unwrap().is_file() {
                continue;
            }
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let content_type = match path.extension().and_then(|s| s.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript",
                Some("css") => "text/css",
                Some("woff") => "font/woff",
                Some("woff2") => "font/woff2",
                Some("svg") => "image/svg+xml",
                Some("png") => "image/png",
                _ => continue,
            };
            let url = format!("/{relative}");
            files.push(format!(
                "{url:?}=>Some(({content_type:?}, include_bytes!({:?}))),",
                path.canonicalize().unwrap()
            ));
        }
    }
    files.sort();
    let code = format!(
        "fn lookup(url:&str)->Option<(&'static str,&'static [u8])>{{ match url {{ {} _=>None }} }}",
        files.join("\n")
    );
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("assets.rs"),
        code,
    )
    .unwrap();
}
