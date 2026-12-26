//! D139: the sample app, embedded from `examples/sample-app` and served to the dashboard as
//! one release ZIP. The welcome screen deploys it, and people can download it to try an upload.

use crate::naming::MANIFEST_FILE;
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const FILES: &[(&str, &str)] = &[
    (
        "pb_public/index.html",
        include_str!("../examples/sample-app/pb_public/index.html"),
    ),
    (
        "pb_hooks/rummage.pb.js",
        include_str!("../examples/sample-app/pb_hooks/rummage.pb.js"),
    ),
    (
        "pb_migrations/1_create_finds.js",
        include_str!("../examples/sample-app/pb_migrations/1_create_finds.js"),
    ),
];
const MANIFEST: &str = include_str!("../examples/sample-app/manifest.json");

/// The archive, the same bytes on every call. Its manifest names the default runtime, which is
/// what a new app gets.
pub fn archive() -> Vec<u8> {
    let mut manifest: serde_json::Value =
        serde_json::from_str(MANIFEST).expect("the sample manifest is JSON");
    manifest["pocketbase"] = crate::runtime::latest().into();
    let manifest = manifest.to_string();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    for (name, body) in FILES.iter().chain(&[(MANIFEST_FILE, manifest.as_str())]) {
        zip.start_file(*name, options)
            .and_then(|()| Ok(zip.write_all(body.as_bytes())?))
            .expect("writing to memory");
    }
    zip.finish().expect("writing to memory").into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_is_stable_and_holds_every_sample_file() {
        let bytes = archive();
        assert_eq!(bytes, archive());
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        names.sort();
        let mut on_disk = Vec::new();
        // Relative: the runner builds in a container and runs the binary on the host.
        let root = std::path::Path::new("examples/sample-app");
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            let files = if path.is_dir() {
                std::fs::read_dir(&path)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .collect()
            } else {
                vec![path]
            };
            for f in files {
                on_disk.push(f.strip_prefix(root).unwrap().to_str().unwrap().to_string());
            }
        }
        on_disk.sort();
        assert_eq!(names, on_disk);
        let manifest: serde_json::Value =
            serde_json::from_reader(zip.by_name(MANIFEST_FILE).unwrap()).unwrap();
        assert_eq!(manifest["pocketbase"], crate::runtime::latest());
        // One click has to be enough: nothing to fill in before it runs.
        assert!(manifest.get("required_variables").is_none());
    }
}
