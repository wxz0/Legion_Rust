fn main() {
    #[cfg(windows)]
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent".into())
            .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
            .with_debug_info(cfg!(debug_assertions)),
    )
    .expect("compile desktop UI");
}
