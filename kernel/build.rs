fn main() {
    println!("cargo:rustc-link-arg=-Tkernel/linker.ld");
    println!("cargo:rustc-rustc-arg=-Ccode-model=kernel");
    println!("cargo:rerun-if-changed=linker.ld");
}
