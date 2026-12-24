use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    bundle_and_compress(Path::new("static/css"), "css", &out_dir, "style.css");
    bundle_and_compress(Path::new("static/js"), "js", &out_dir, "app.js");
}

fn bundle_and_compress(src_dir: &Path, ext: &str, out_dir: &Path, out_name: &str) {
    println!("cargo:rerun-if-changed={}", src_dir.display());

    let mut files: Vec<PathBuf> = fs::read_dir(src_dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", src_dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if !path.is_file() {
                return None;
            }
            let file_name = path.file_name()?.to_str()?;
            if file_name.starts_with('.') {
                return None;
            }
            if path.extension().and_then(|e| e.to_str()) == Some(ext) {
                Some(path)
            } else {
                None
            }
        })
        .collect();

    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    assert!(
        !files.is_empty(),
        "no .{ext} files found in {}",
        src_dir.display()
    );

    let mut combined = String::new();
    for path in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(text.trim_end_matches('\n'));
        combined.push('\n');
    }

    let raw_bytes = combined.as_bytes();
    fs::write(out_dir.join(out_name), raw_bytes)
        .unwrap_or_else(|e| panic!("failed to write {out_name}: {e}"));

    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(raw_bytes).expect("gzip write failed");
    let gz_bytes = gz.finish().expect("gzip finish failed");
    fs::write(out_dir.join(format!("{out_name}.gz")), &gz_bytes)
        .unwrap_or_else(|e| panic!("failed to write {out_name}.gz: {e}"));

    // quality=11 (max), lgwin=22
    let mut br_bytes = Vec::new();
    {
        let mut br = brotli::CompressorWriter::new(&mut br_bytes, 4096, 11, 22);
        br.write_all(raw_bytes).expect("brotli write failed");
        br.flush().expect("brotli flush failed");
    }
    fs::write(out_dir.join(format!("{out_name}.br")), &br_bytes)
        .unwrap_or_else(|e| panic!("failed to write {out_name}.br: {e}"));
}
