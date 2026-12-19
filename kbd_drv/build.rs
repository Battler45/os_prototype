fn main() {
    println!("cargo:rustc-link-arg=-Tkbd_drv/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
}
