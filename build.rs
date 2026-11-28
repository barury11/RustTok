fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.ends_with("windows-msvc") {
        let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("app.manifest");
        println!("cargo:rustc-link-arg-bin=rusttok=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=rusttok=/MANIFESTINPUT:{}",
            manifest.display()
        );
        println!("cargo:rustc-link-arg-bin=rusttok=/DYNAMICBASE");
        println!("cargo:rustc-link-arg-bin=rusttok=/NXCOMPAT");
    }
}
