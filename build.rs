// Icoon en naam in het exe-bestand. Het .res-bestand is gemaakt met: rc /fo clipper.res clipper.rc
fn main() {
    println!("cargo:rerun-if-changed=icoon/clipper.res");
    println!("cargo:rustc-link-arg-bins={}/icoon/clipper.res", env!("CARGO_MANIFEST_DIR"));
}
