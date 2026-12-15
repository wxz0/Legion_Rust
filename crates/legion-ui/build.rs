fn main() {
    #[cfg(windows)]
    slint_build::compile_with_config(
        "ui/dashboard.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent-dark".into()),
    )
    .expect("compile desktop dashboard");
}
