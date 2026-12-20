use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

// Only explicitly pinned release metadata goes into a configured binary.
// Never glob a directory containing seed data or read pins from the bundle.
fn bundle() -> String {
    for key in [
        "EQ_REPAIR_DIR",
        "EQ_REPAIR_CATALOG_SHA256",
        "EQ_REPAIR_MANIFEST_SHA256",
    ] {
        println!("cargo::rerun-if-env-changed={key}");
    }
    let Some(root) = env::var_os("EQ_REPAIR_DIR") else {
        return "None".into();
    };
    let root = PathBuf::from(root)
        .canonicalize()
        .expect("Cannot open EQ_REPAIR_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let copy = |name: &str, pin: &str| {
        let path = root.join(name);
        println!("cargo::rerun-if-changed={}", path.display());
        assert!(path.metadata().unwrap().len() <= 16 << 20);
        let bytes = fs::read(path).unwrap();
        assert_eq!(
            Sha256::digest(&bytes)
                .iter()
                .fold(String::new(), |mut s, byte| {
                    use std::fmt::Write;
                    write!(s, "{byte:02x}").unwrap();
                    s
                }),
            pin,
            "Wrong digest for {name}"
        );
        fs::write(out.join(name), &bytes).unwrap();
        bytes
    };
    copy(
        "manifest.json",
        &env::var("EQ_REPAIR_MANIFEST_SHA256").unwrap(),
    );
    let pin = env::var("EQ_REPAIR_CATALOG_SHA256").unwrap();
    let catalog: serde_json::Value = serde_json::from_slice(&copy("catalog.json", &pin)).unwrap();
    let include = |name: &str| format!("include_bytes!({:?})", out.join(name));
    let mut code = format!(
        "Some(Bundle {{manifest: {}, pin: {pin:?}, files: &[(\"catalog.json\", {}),",
        include("manifest.json"),
        include("catalog.json")
    );
    for layer in catalog["layers"].as_array().unwrap() {
        let name = layer["torrent"].as_str().unwrap();
        let id = name.strip_suffix(".torrent").expect("Expected a torrent");
        assert!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        );
        copy(name, layer["sha256"].as_str().unwrap());
        code.push_str(&format!("({name:?}, {}),", include(name)));
    }
    code.push_str("]})");
    code
}

fn main() {
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("bundle.rs");
    fs::write(output, bundle()).unwrap();
    println!("cargo::rerun-if-changed=build.rs");
    println!(
        "cargo::rustc-env=LAUNCHER_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
