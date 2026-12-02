use std::collections::HashMap;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    // Slint Material Components 1.1.0, vendored from https://material.slint.dev (MIT).
    let material = manifest.join("../../vendor/material-1.1.0").canonicalize().expect("vendor/material-1.1.0 is present");
    // Translations: lang/<code>/LC_MESSAGES/ffmpeg-aui-gui.po (English text is the key).
    let lang = manifest.join("../../lang").canonicalize().expect("lang/ is present");
    println!("cargo:rerun-if-changed={}", lang.display());
    let config = slint_build::CompilerConfiguration::new()
        .with_library_paths(HashMap::from([("material".to_string(), material)]))
        .with_style("fluent-dark".into())
        .with_bundled_translations(lang)
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("ui/app.slint compiles");
}
