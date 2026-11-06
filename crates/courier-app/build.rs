//! Embed the Vite build (`frontend/dist`) into the binary as a static table.
//! The UI is served from memory through the `courier-app://` scheme, so the
//! installed app never reads web content from a writable location.

use std::{env, fmt::Write as _, fs, path::Path};

fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
    {
        "html" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn collect(dir: &Path, root: &Path, out: &mut Vec<(String, std::path::PathBuf)>) {
    for entry in fs::read_dir(dir).expect("read frontend/dist") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect(&path, root, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((format!("/{rel}"), path));
        }
    }
}

fn main() {
    let manifest = env::var("CARGO_MANIFEST_DIR").unwrap();
    let dist = Path::new(&manifest).join("../../frontend/dist").canonicalize().unwrap_or_else(|_| {
        panic!("frontend/dist is missing. Build the UI first: npm --prefix frontend ci && npm --prefix frontend run build")
    });
    println!("cargo::rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    collect(&dist, &dist, &mut files);
    files.sort();
    assert!(
        files.iter().any(|(p, _)| p == "/index.html"),
        "frontend/dist has no index.html"
    );

    let mut code = String::from("pub static ASSETS: &[Asset] = &[\n");
    for (path, abs) in &files {
        writeln!(
            code,
            "    Asset {{ path: {path:?}, mime: {:?}, bytes: include_bytes!({:?}) }},",
            mime(abs),
            abs.display().to_string()
        )
        .unwrap();
    }
    code.push_str("];\n");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("assets.rs");
    fs::write(out, code).unwrap();
}
