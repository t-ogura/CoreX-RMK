//! This build script copies the `memory.x` file from the crate root into
//! a directory where the linker can always find it at build time.
//! For many projects this is optional, as the linker always searches the
//! project root directory -- wherever `Cargo.toml` is. However, if you
//! are using a workspace or have a more complicated build setup, this
//! build script becomes required. Additionally, by requesting that
//! Cargo re-run the build script whenever `memory.x` is changed,
//! updating `memory.x` ensures a rebuild of the application with the
//! new memory settings.
//!
//! The build script also sets the linker flags to tell it which link script to use.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::{env, fs};

use const_gen::*;
use xz2::read::XzEncoder;

fn main() {
    println!(r#"cargo:rustc-check-cfg=cfg(feature, values("raytac-r-a14", "minew-r-rev1_1", "encoder-fpc-port1", "raytac-l-rev1", "paw-line-diagnostics", "paw-diagnostics", "left-modules"))"#);
    let raytac = env::var_os("CARGO_FEATURE_RAYTAC_R_A14").is_some();
    println!("cargo:rerun-if-env-changed=COREX_RAYTAC_APP_BASE");
    println!("cargo:rerun-if-env-changed=KEYBOARD_TOML_PATH");
    // Generate vial config at the root of project
    println!("cargo:rerun-if-changed=vial.json");
    println!("cargo:rerun-if-changed=vial-raytac.json");
    generate_vial_config(raytac);

    // Put `memory.x` in our output directory and ensure it's
    // on the linker search path.
    let out = &PathBuf::from(env::var_os("OUT_DIR").unwrap());
    if raytac {
        let base = match env::var("COREX_RAYTAC_APP_BASE").as_deref() {
            Ok("0x26000") => 0x26000,
            Ok("0x27000") => 0x27000,
            _ => panic!("Select the installed SoftDevice through build.sh"),
        };
        // link.x may find memory.x in the crate directory before OUT_DIR.
        // A linker symbol selects the same base whichever copy is found.
        println!("cargo:rustc-link-arg=--defsym=COREX_RAYTAC_FLASH_BASE={base:#x}");
    }
    File::create(out.join("memory.x"))
        .unwrap()
        .write_all(include_bytes!("memory.x"))
        .unwrap();
    println!("cargo:rustc-link-search={}", out.display());

    // By default, Cargo will re-run a build script whenever
    // any file in the project changes. By specifying `memory.x`
    // here, we ensure the build script is only re-run when
    // `memory.x` is changed.
    println!("cargo:rerun-if-changed=memory.x");

    println!("cargo:rerun-if-changed=keyboard.toml");
    println!("cargo:rerun-if-changed=keyboard-raytac.toml");
    println!("cargo:rerun-if-changed=keyboard-minew.toml");
    println!("cargo:rerun-if-changed=keyboard-minew-encoder.toml");
    println!("cargo:rerun-if-changed=keyboard-raytac-encoder.toml");

    // Specify linker arguments.

    // `--nmagic` is required if memory section addresses are not aligned to 0x10000,
    // for example the FLASH and RAM sections in your `memory.x`.
    // See https://github.com/rust-embedded/cortex-m-quickstart/pull/95
    println!("cargo:rustc-link-arg=--nmagic");

    // Set the linker script to the one provided by cortex-m-rt.
    println!("cargo:rustc-link-arg=-Tlink.x");

    // Set the extra linker script from defmt
    println!("cargo:rustc-link-arg=-Tdefmt.x");
}

fn generate_vial_config(raytac: bool) {
    // Generated vial config file
    let out_file = Path::new(&env::var_os("OUT_DIR").unwrap()).join("config_generated.rs");

    let p = Path::new(if raytac { "vial-raytac.json" } else { "vial.json" });
    let mut content = String::new();
    match File::open(p) {
        Ok(mut file) => {
            file.read_to_string(&mut content)
                .expect("Cannot read vial.json");
        }
        Err(e) => println!("Cannot find vial.json {:?}: {}", p, e),
    };

    let mut definition = json::parse(&content).unwrap();
    let trackpoint = env::var_os("CARGO_FEATURE_YDX_PORT1").is_some();
    if trackpoint {
        assert!(raytac);
        definition["name"] = "CoreX PAW + YDX (bench)".into();
        definition["layouts"]["keymap"].push(json::array![
            json::object! { "r": 0, "rx": 0, "ry": 7, "x": 0, "y": 0, "w": 2 }, "4,6",
            json::object! { "w": 2 }, "5,6"
        ]).unwrap();
    }
    let vial_cfg = json::stringify(definition);
    let mut keyboard_def_compressed: Vec<u8> = Vec::new();
    XzEncoder::new(vial_cfg.as_bytes(), 6)
        .read_to_end(&mut keyboard_def_compressed)
        .unwrap();

    let keyboard_id: Vec<u8> = if trackpoint { b"CoreXTP1".to_vec() } else if env::var_os("CARGO_FEATURE_IQS_P8_PORT1_PAW").is_some() { b"CoreXP81".to_vec() } else if raytac { b"CoreXRY1".to_vec() } else { b"CoreXPR1".to_vec() };
    let const_declarations = [
        const_declaration!(pub VIAL_KEYBOARD_DEF = keyboard_def_compressed),
        const_declaration!(pub VIAL_KEYBOARD_ID = keyboard_id),
    ]
    .map(|s| "#[allow(clippy::redundant_static_lifetimes)]\n".to_owned() + s.as_str())
    .join("\n");
    fs::write(out_file, const_declarations).unwrap();
}
