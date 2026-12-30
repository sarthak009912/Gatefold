fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/gatefold.rc");
        println!("cargo:rerun-if-changed=assets/gatefold.ico");
        embed_resource::compile("assets/gatefold.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Failed to embed the Gatefold icon");
    }
}
