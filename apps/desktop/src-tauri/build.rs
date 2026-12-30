fn main() {
    // D1 wedge attribution (2026-11-13): a linker map next to the exe lets
    // the boot-guard wedge snapshot (thread RIPs at hang onset) decode to
    // real function names. Text sidecar only — it changes nothing the exe
    // ships and is safe to leave on in every profile.
    #[cfg(target_os = "windows")]
    println!("cargo:rustc-link-arg=/MAP");
    tauri_build::build()
}
