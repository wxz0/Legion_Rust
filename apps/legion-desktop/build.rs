#[path = "../windows_manifest.rs"]
mod manifest;

fn main() {
    manifest::embed("LegionUI", "asInvoker");
}
