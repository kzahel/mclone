#[cfg(mclone_vanilla_reference)]
#[path = "../reference_tools/vanilla_lod_perf.rs"]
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
