use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/receiver/nv12.h");
    let firmware = "firmware/tapveo-xiao-esp32s3-v0.4.1.bin";
    println!("cargo:rerun-if-changed={firmware}");
    assert!(
        std::path::Path::new(firmware).is_file(),
        "Missing Tapveo firmware. Run python scripts/fetch_firmware.py first. See docs/build.md for offline builds."
    );
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "macos" {
        println!("cargo:rerun-if-changed=src/receiver/vt.c");
        cc::Build::new()
            .opt_level(3)
            .file("src/receiver/vt.c")
            .compile("luma_vt");
        for framework in ["VideoToolbox", "CoreMedia", "CoreVideo", "CoreFoundation"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        println!("cargo:rerun-if-changed=src/receiver/mf.cpp");
        let mut mf = cc::Build::new();
        mf.cpp(true)
            .cpp_link_stdlib(None)
            .opt_level(3)
            .flag_if_supported("-fno-exceptions")
            .flag_if_supported("-fno-rtti")
            .file("src/receiver/mf.cpp")
            .compile("luma_mf");
        for lib in ["mfuuid", "wmcodecdspuuid", "ole32"] {
            println!("cargo:rustc-link-lib={lib}");
        }
        if env::var("CARGO_CFG_TARGET_ENV").unwrap() == "gnu" {
            let out = std::path::PathBuf::from(env::var_os("OUT_DIR").unwrap());
            for lib in ["libstdc++.a", "libwinpthread.a"] {
                let res = mf
                    .get_compiler()
                    .to_command()
                    .arg(format!("-print-file-name={lib}"))
                    .output()
                    .unwrap();
                assert!(res.status.success(), "Cannot locate {lib}");
                let path = String::from_utf8(res.stdout).unwrap();
                std::fs::copy(path.trim(), out.join(lib)).unwrap();
            }
            println!("cargo:rustc-link-search=native={}", out.display());
        }
        let path = std::path::Path::new("assets/brand/LumaPort.ico");
        println!("cargo:rerun-if-changed={}", path.display());
        winresource::WindowsResource::new()
            .set("ProductName", "LumaPort")
            .set("FileDescription", "LumaPort")
            .set_icon(path.to_str().unwrap())
            .compile()
            .unwrap();
    }
}
