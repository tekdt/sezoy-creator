//! `emit` — dung anh FAT16 tu cay ESP that (chi doc) de kiem cheo bang 7z.
//!
//! Chay: cargo run --offline --example emit

use std::fs;
use std::path::Path;

fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, root, out);
        } else {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((format!("/{rel}"), fs::read(&p).unwrap()));
        }
    }
}

fn main() {
    let base = Path::new(r"D:\sezoy-lab\n1n2\esp");
    let mut raw: Vec<(String, Vec<u8>)> = Vec::new();
    if base.exists() {
        walk(base, base, &mut raw);
    } else {
        raw.push(("/EFI/BOOT/BOOTX64.EFI".to_string(), vec![0xAAu8; 3000]));
    }
    let files: Vec<sezoy_creator::mkmedia::MediaFile> = raw
        .into_iter()
        .map(|(p, d)| sezoy_creator::mkmedia::MediaFile::new(p, d))
        .collect();
    println!("nap {} file", files.len());
    let img =
        sezoy_creator::mkmedia::build_fat16(sezoy_creator::mkmedia::DEFAULT_ESP_BYTES, &files)
            .unwrap();
    let out = r"D:\sezoy-lab\rust-media.img";
    fs::write(out, &img).unwrap();
    println!(
        "ghi {out} ({} B) sha256={}",
        img.len(),
        sezoy_creator::mkmedia::sha256_hex(&img)
    );
}
