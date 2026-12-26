// Icon and name in the exe file. The .res file was made with: rc /fo clippie.res clippie.rc
fn main() {
    println!("cargo:rerun-if-changed=icon/clippie.res");
    println!("cargo:rustc-link-arg-bins={}/icon/clippie.res", env!("CARGO_MANIFEST_DIR"));
}
