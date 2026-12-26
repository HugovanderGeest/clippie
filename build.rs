// Icon and name in the exe file. The .res file was made with: rc /fo clipper.res clipper.rc
fn main() {
    println!("cargo:rerun-if-changed=icon/clipper.res");
    println!("cargo:rustc-link-arg-bins={}/icon/clipper.res", env!("CARGO_MANIFEST_DIR"));
}
