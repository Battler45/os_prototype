fn main() {
    println!("cargo:rustc-link-arg=-Tnet_server/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
}
