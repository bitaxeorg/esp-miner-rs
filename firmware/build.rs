//! The board of the selected feature, for the firmware. `bitaxe-<number>` names a board by its
//! number; the NerdAxe and NerdQAxe boards and `devkit` have none. `BOARD_VERSION`, its number, empty without one; `BOARD_SUFFIX`, the number after a space,
//! to follow a name; `BOARD_NAME`, its model as the API names it; `BOARD_BRAND`, `Bitaxe`,
//! `NerdAxe` or `NerdQAxe`; `BOARD_TITLE`, brand and family for people; `BOARD_PREFIX`, its default
//! hostname; `BOARD_IMAGE`, the feature, which names its firmware file in a release. And the web
//! assets of `web/`, gzipped into `OUT_DIR`, with `WEB_ASSETS_VERSION`, their CRC-32.

use std::{env, fs, path::Path};

/// Files of `web/` served gzipped.
const WEB_ASSETS: [&str; 5] = [
    "htmx.min.js",
    "style.css",
    "app.js",
    "recovery.html",
    "favicon.ico",
];

/// The boards without a number: the feature, the default hostname and the model.
const UNNUMBERED: [(&str, &str, &str); 6] = [
    ("devkit", "bitaxe", "DevKit"),
    ("nerdaxe", "nerdaxe", "NerdAxe"),
    ("nerdaxe-gamma", "nerdaxe", "NerdAxeGamma"),
    ("nerdaxe-gaia", "nerdaxe", "NerdAxeGaia"),
    ("nerdqaxe-plus", "nerdqaxe", "NerdQAxe+"),
    ("nerdqaxe-plus-plus", "nerdqaxe", "NerdQAxe++"),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = env::var("OUT_DIR").expect("OUT_DIR");
    let mut all = Vec::new();
    for name in WEB_ASSETS {
        let path = Path::new("web").join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let data = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        fs::write(Path::new(&out).join(format!("{name}.gz")), gzip(&data)).expect("write");
        all.extend_from_slice(&data);
    }
    // in the assets' addresses, so that browsers load them again once they change
    println!("cargo:rustc-env=WEB_ASSETS_VERSION={:08x}", crc32(&all));

    let version = env::vars()
        .find_map(|(key, _)| {
            key.strip_prefix("CARGO_FEATURE_BITAXE_")
                .filter(|rest| rest.chars().all(|c| c.is_ascii_digit()))
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let unnumbered = UNNUMBERED.into_iter().find(|(feature, ..)| {
        let key = feature.to_uppercase().replace('-', "_");
        env::var_os(format!("CARGO_FEATURE_{key}")).is_some()
    });
    let (image, prefix) = match unnumbered {
        Some((feature, prefix, _)) => (feature.to_owned(), prefix),
        None => (format!("bitaxe-{version}"), "bitaxe"),
    };
    let name = match version.parse::<u32>().unwrap_or(0) {
        _ if unnumbered.is_some() => unnumbered.map_or("", |(.., name)| name),
        100..=199 => "Max",
        200..=299 => "Ultra",
        300..=399 => "Hex",
        400..=499 => "Supra",
        650 => "GammaDuo",
        600..=699 => "Gamma",
        700..=799 => "SupraHex",
        800..=899 => "GammaTurbo",
        1200..=1299 => "NajaDuo",
        1300..=1399 => "GammaHex",
        _ => "",
    };
    let (brand, title) = match prefix {
        "nerdaxe" => (
            "NerdAxe",
            format!("NerdAxe {}", name.trim_start_matches("NerdAxe"))
                .trim_end()
                .to_owned(),
        ),
        "nerdqaxe" => ("NerdQAxe", name.to_owned()),
        _ => ("Bitaxe", format!("Bitaxe {name}")),
    };
    let suffix = if version.is_empty() {
        String::new()
    } else {
        format!(" {version}")
    };
    println!("cargo:rustc-env=BOARD_VERSION={version}");
    println!("cargo:rustc-env=BOARD_SUFFIX={suffix}");
    println!("cargo:rustc-env=BOARD_NAME={name}");
    println!("cargo:rustc-env=BOARD_BRAND={brand}");
    println!("cargo:rustc-env=BOARD_TITLE={title}");
    println!("cargo:rustc-env=BOARD_PREFIX={prefix}");
    println!("cargo:rustc-env=BOARD_IMAGE={image}");
}

/// `data` as a gzip file: header, deflate stream, CRC-32 and size.
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 2, 0xff];
    out.extend(miniz_oxide::deflate::compress_to_vec(data, 10));
    out.extend(crc32(data).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| {
            if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            }
        })
    })
}
