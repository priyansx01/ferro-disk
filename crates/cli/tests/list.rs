//! `ferrodisk list --image` on the fixture disk, end to end.

use std::process::Command;

#[test]
fn list_image_shows_partitions_and_free_space() {
    let dir = std::env::temp_dir().join(format!("fd-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("disk.img");
    let d =
        ferrodisk_core::io::MemDisk::from_fixture(include_bytes!("../../fs/tests/fixtures/gpt-mixed.fdfx"))
            .unwrap();
    std::fs::write(&img, d.bytes()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ferrodisk"))
        .args(["list", "--image"])
        .arg(&img)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("GPT"), "{text}");
    for want in [
        "EFI system",
        "FAT32",
        "FDESP",
        "Microsoft reserved",
        "NTFS",
        "exFAT",
        "Windows recovery",
        "Unallocated",
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
    let json = Command::new(env!("CARGO_BIN_EXE_ferrodisk"))
        .args(["list", "--json", "--image"])
        .arg(&img)
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["disks"][0]["partitions"].as_array().unwrap().len(), 5);
    std::fs::remove_dir_all(&dir).unwrap();
}
