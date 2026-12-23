fn main() -> Result<(), std::env::VarError> {
    let root = std::env::var("CARGO_MANIFEST_DIR")?;
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::metadata=lib_dir={root}/lib");
    println!("cargo::metadata=include={root}/include");
    Ok(())
}
