use super::*;
use std::io::Write;
use zip::{write::SimpleFileOptions, ZipWriter};

fn package(paths: &[&str], link: bool) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for path in paths {
        zip.start_file(*path, SimpleFileOptions::default()).unwrap();
        zip.write_all(b"{}").unwrap();
    }
    if link {
        zip.add_symlink("link", "plugin.json", SimpleFileOptions::default())
            .unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn rejected(bytes: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    assert!(extract(bytes, &dir.path().join("test.app")).is_err());
    assert!(!dir.path().join("escaped").exists());
}

#[test]
fn rejects_unsafe_paths_duplicates_links_and_reserved_state() {
    for name in [
        "../escaped",
        "..\\escaped",
        "a//b",
        "plugin.json:stream",
        "NUL.js",
        "dir./file",
        "AUX ",
        "a/com1.txt",
        "dir/LPT\u{b2}",
        "dir/CONIN$",
        "C:/absolute",
        "/root",
        "PLUGIN.JSON",
        "memories/log",
        ".disabled",
        ".ark-package-files.json",
    ] {
        rejected(&package(&["plugin.json", name], false));
    }
    rejected(&package(&["plugin.json"], true));
    rejected(&package(&["nested/plugin.json"], false));
    let mut duplicate = package(&["plugin.json", "plugiN.json"], false);
    for i in 0..duplicate.len() - 10 {
        if &duplicate[i..i + 11] == b"plugiN.json" {
            duplicate[i + 5] = b'n';
        }
    }
    rejected(&duplicate);
}

#[test]
fn rejects_wrong_sizes_crc_and_excessive_entry_count() {
    let bytes = package(&["plugin.json"], false);
    let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    for size in [1, 3, MAX_CONTENT as u32 + 1] {
        let mut modified = bytes.clone();
        modified[central + 24..central + 28].copy_from_slice(&size.to_le_bytes());
        rejected(&modified);
    }
    let mut corrupt = bytes.clone();
    corrupt[central + 16] ^= 1;
    rejected(&corrupt);
    let mut count = bytes;
    let offset = count.len() - 22 + 8;
    count[offset..offset + 4].copy_from_slice(&[1, 4, 1, 4]);
    rejected(&count);
    rejected(&vec![0; MAX_ARCHIVE + 1]);
}
