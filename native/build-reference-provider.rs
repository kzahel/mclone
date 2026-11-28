fn main() {
    println!("cargo::rerun-if-env-changed=MCLONE_PUBLIC_DISTRIBUTION");
    println!("cargo::rustc-check-cfg=cfg(mclone_vanilla_reference)");
    if std::env::var_os("MCLONE_PUBLIC_DISTRIBUTION").is_none() {
        println!("cargo::rustc-cfg=mclone_vanilla_reference");
    }
}
