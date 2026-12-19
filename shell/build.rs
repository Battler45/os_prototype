fn main() {
    println!("cargo:rustc-link-arg=-Tshell/linker.ld");
    println!("cargo:rerun-if-changed=linker.ld");
}
