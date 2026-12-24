fn main() -> ergo_sbe::miette::Result<()> {
    ergo_sbe::generate(
        ergo_sbe::SchemaSource::file("orders.xml"),
        ergo_sbe::GenerationConfig::new("orders"),
    )?
    .write_to_out_dir()?;
    Ok(())
}
