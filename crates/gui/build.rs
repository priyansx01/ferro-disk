//! Embeds a Windows manifest that asks for administrator rights
//! (FAILURE-MODES P0-6), since reading raw disks needs them. Does nothing
//! on other targets.

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        use embed_manifest::manifest::ExecutionLevel;
        use embed_manifest::{embed_manifest, new_manifest};
        embed_manifest(
            new_manifest("Ferrodisk").requested_execution_level(ExecutionLevel::RequireAdministrator),
        )
        .expect("unable to embed the Windows manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
