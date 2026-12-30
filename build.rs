fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/gatefold.rc");
        println!("cargo:rerun-if-changed=assets/gatefold.ico");
        println!("cargo:rerun-if-changed=LICENSE");
        let version = [
            concat!("GF_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
            concat!("GF_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
            concat!("GF_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
        ];
        embed_resource::compile("assets/gatefold.rc", &version)
            .manifest_required()
            .expect("Failed to embed the Gatefold icon");
    }
}
