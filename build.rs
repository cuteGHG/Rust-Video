fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=ui/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("ui/icon.ico");
        res.set("ProductName", "VJ Studio");
        res.set("FileDescription", "VJ Studio – Live Video Mixer");
        res.compile().expect("Windows-Ressourcen");
        // Media Foundation fehlt auf Windows-N-Editionen: erst laden, wenn ein Video geöffnet wird.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            for dll in ["mf", "mfplat", "mfreadwrite"] {
                println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}.dll");
            }
            println!("cargo:rustc-link-arg-bins=delayimp.lib");
        }
    }
}
