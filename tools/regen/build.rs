// The bindings directory is named after the target the tool runs on.
fn main() {
    println!("cargo::rustc-env=REGEN_TARGET={}", std::env::var("TARGET").unwrap());
}
