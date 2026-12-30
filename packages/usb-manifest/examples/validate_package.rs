//! Developer CLI for the package validator: run either validation scope
//! against a package root and print the JSON report.
//!
//! Usage:
//!   cargo run -p unoone-usb-manifest --example validate_package -- <root> [identity|boot-gate|launch]
//!
//! `identity` checks package identity, `boot-gate` checks fast inference
//! runtime profiles, and `launch` checks the complete DesktopLaunch asset set.

use std::path::Path;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(root) = args.next() else {
        eprintln!("usage: validate_package <root> [identity|boot-gate|launch]");
        std::process::exit(2);
    };
    let scope = match args.next().as_deref() {
        None | Some("launch") => unoone_usb_manifest::ValidationScope::DesktopLaunch,
        Some("identity") => unoone_usb_manifest::ValidationScope::PackageIdentity,
        Some("boot-gate") => unoone_usb_manifest::ValidationScope::BootGate,
        Some(other) => {
            eprintln!("unknown scope '{other}': expected 'identity', 'boot-gate', or 'launch'");
            std::process::exit(2);
        }
    };
    let report = unoone_usb_manifest::validate_package(Path::new(&root), scope);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serializes")
    );
    if !report.valid {
        std::process::exit(1);
    }
}
