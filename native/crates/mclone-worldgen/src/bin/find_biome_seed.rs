#[cfg(mclone_vanilla_reference)]
#[path = "../reference_tools/find_biome_seed.rs"]
mod reference_tool;

fn main() {
    #[cfg(mclone_vanilla_reference)]
    reference_tool::main();
    #[cfg(not(mclone_vanilla_reference))]
    {
        eprintln!(
            "{}",
            mclone_worldgen::VANILLA_OVERWORLD_REFERENCE_UNAVAILABLE
        );
        std::process::exit(1);
    }
}
