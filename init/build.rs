fn main() {
    println!("cargo:rustc-link-arg=-Tinit/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
}
