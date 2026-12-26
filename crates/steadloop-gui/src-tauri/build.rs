use std::path::PathBuf;

fn main() {
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if profile != "release"
        && let Ok(target) = std::env::var("TARGET")
    {
        let ext = if target.contains("windows") {
            ".exe"
        } else {
            ""
        };
        let bin_dir = PathBuf::from("binaries");
        let sidecar = bin_dir.join(format!("steadloop-{target}{ext}"));
        if !sidecar.exists() {
            let _ = std::fs::create_dir_all(&bin_dir);
            let _ = std::fs::write(&sidecar, b"");
        }
    }

    tauri_build::build()
}
