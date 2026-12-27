use std::{env, fs, path::PathBuf};

fn rounded(x: f64, y: f64, w: f64, h: f64, r: f64) -> f64 {
    let (dx, dy) = (x.abs() - w + r, y.abs() - h + r);
    dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - r
}

// Two nested screens with a shared lower edge and a cursor dot.
fn pixel(x: f64, y: f64) -> [u8; 4] {
    if rounded(x - 128., y - 128., 126., 126., 60.) > 0. {
        return [0; 4];
    }
    if (x - 165.).hypot(y - 166.) < 16. {
        return [253, 188, 104, 255];
    }
    if rounded(x - 94., y - 110., 41., 64., 22.).abs() < 9. {
        return [117, 239, 216, 255];
    }
    if rounded(x - 151., y - 143., 44., 65., 23.).abs() < 9. {
        return [240, 255, 255, 255];
    }
    [14, (47. + y * 0.07) as u8, (68. + x * 0.05) as u8, 255]
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/receiver/nv12.h");
    let firmware = "firmware/tapveo-xiao-esp32s3-v0.4.1.bin";
    println!("cargo:rerun-if-changed={firmware}");
    assert!(
        std::path::Path::new(firmware).is_file(),
        "Missing Tapveo firmware. Run python scripts/fetch_firmware.py first. See docs/build.md for offline builds."
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut rgba = Vec::new();
    for y in 0..256 {
        for x in 0..256 {
            rgba.extend(pixel(x as f64 + 0.5, y as f64 + 0.5));
        }
    }
    fs::write(out.join("icon.rgba"), &rgba).unwrap();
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
            for lib in ["libstdc++.a", "libwinpthread.a"] {
                let res = mf
                    .get_compiler()
                    .to_command()
                    .arg(format!("-print-file-name={lib}"))
                    .output()
                    .unwrap();
                assert!(res.status.success(), "Cannot locate {lib}");
                let path = String::from_utf8(res.stdout).unwrap();
                fs::copy(path.trim(), out.join(lib)).unwrap();
            }
            println!("cargo:rustc-link-search=native={}", out.display());
        }
        let mut ico = vec![0u8, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0];
        let length = 40u32 + 256 * 256 * 4 + 256 * 32;
        for n in [
            length,
            22,
            40,
            256,
            512,
            0x00200001,
            0,
            256 * 256 * 4,
            0,
            0,
            0,
            0,
        ] {
            ico.extend(n.to_le_bytes());
        }
        for row in rgba.as_chunks::<1024>().0.iter().rev() {
            for p in row.as_chunks::<4>().0 {
                ico.extend([p[2], p[1], p[0], p[3]]);
            }
        }
        ico.resize(22 + length as usize, 0);
        let path = out.join("lumaport.ico");
        fs::write(&path, ico).unwrap();
        winresource::WindowsResource::new()
            .set("ProductName", "LumaPort")
            .set("FileDescription", "LumaPort")
            .set_icon(path.to_str().unwrap())
            .compile()
            .unwrap();
    }
}
