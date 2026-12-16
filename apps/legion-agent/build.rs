#[path = "../windows_manifest.rs"]
mod manifest;

fn main() {
    // Debug builds can run the isolated mock under a standard desktop token.
    // The production named pipe always enforces elevation, including in debug builds.
    let level = if std::env::var("PROFILE").as_deref() == Ok("release") {
        "requireAdministrator"
    } else {
        "asInvoker"
    };
    manifest::embed("LegionAgent", level);
}
