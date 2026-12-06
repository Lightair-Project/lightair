fn main() {
    // The COM entry points (DllGetClassObject, DllCanUnloadNow, DllRegisterServer) are exported
    // for COM and regsvr32, which find them in the DLL's export table; the linker warns (LNK4104)
    // that they also land in the import library, which nothing links against.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-cdylib-link-arg=/IGNORE:4104");
    }
}
