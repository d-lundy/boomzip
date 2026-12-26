//! Gives the Windows program its icon, its version and its manifest.

fn main() {
    println!("cargo:rerun-if-changed=packaging/windows");
    #[cfg(windows)]
    {
        let number = |name: String| std::env::var(name).unwrap_or_default();
        let parts = ["MAJOR", "MINOR", "PATCH"].map(|p| number(format!("CARGO_PKG_VERSION_{p}")));
        let mut macros = vec![
            format!("VERSION_NUMBERS={},0", parts.join(",")),
            format!("VERSION_TEXT=\"{}\"", parts.join(".")),
        ];
        // GPUI adds one of its own to programs with a window, and there can't be two.
        if std::env::var_os("CARGO_FEATURE_APP").is_some() {
            macros.push("HAS_MANIFEST".into());
        }
        embed_resource::compile("packaging/windows/boomzip.rc", macros)
            .manifest_required()
            .expect("the Windows resources could not be compiled");
    }
}
