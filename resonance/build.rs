fn main() {
    // Bundle the app icon so it shows even when running from the source tree.
    glib_build_tools::compile_resources(&["."], "resources.gresource.xml", "resonance.gresource");
    println!("cargo:rerun-if-changed=../data/icons");
}
