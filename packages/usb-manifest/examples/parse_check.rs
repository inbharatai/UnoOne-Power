// One-off diagnostic: does the CURRENT manifest.json deserialize as PocketManifest?
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).map(String::as_str).unwrap_or("manifest.json");
    let content = std::fs::read_to_string(path).expect("read manifest");
    match serde_json::from_str::<unoone_usb_manifest::PocketManifest>(&content) {
        Ok(m) => println!(
            "PARSE-OK windows_models={}",
            m.platforms.windows.models.len()
        ),
        Err(e) => println!("PARSE-FAIL: {e}"),
    }
}
