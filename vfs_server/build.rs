fn main() {
    println!("cargo:rustc-link-arg=-Tvfs_server/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
}
