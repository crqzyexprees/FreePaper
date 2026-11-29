fn main() {
    // Fluent follows the system light/dark preference and renders on the GPU path.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("compiling ui/app.slint");
}
