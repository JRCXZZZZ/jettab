//! Gives `JetTab.exe` its logo, so File Explorer shows it.
//!
//! Usually a tool (windres) does this, but the light version of Rust does not include it.
//! Here we build the same file by hand: a `.rsrc` section with the images from
//! `logo/jettab.ico`, which the linker puts inside the program.

use std::{env, fs, path::Path};

const TYPE_IMAGE: u32 = 3; // RT_ICON
const TYPE_GROUP: u32 = 14; // RT_GROUP_ICON

fn main() {
    println!("cargo:rerun-if-changed=logo/jettab.ico");
    println!("cargo:rerun-if-changed=build.rs");
    let (arch, toolchain) = (
        env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default(),
        env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default(),
    );
    if arch != "x86_64" || toolchain != "gnu" {
        println!(
            "cargo:warning=JetTab.exe gets no logo: it is only added with x86_64-pc-windows-gnu"
        );
        return;
    }
    let ico = fs::read("logo/jettab.ico").expect("logo/jettab.ico is missing");
    let output = Path::new(&env::var("OUT_DIR").unwrap()).join("logo.o");
    fs::write(&output, object(&ico)).expect("could not write logo.o");
    println!("cargo:rustc-link-arg-bins={}", output.display());
}

fn read16(d: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([d[p], d[p + 1]])
}

fn read32(d: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

fn put(v: &mut Vec<u8>, numbers: &[u32]) {
    for n in numbers {
        v.extend(n.to_le_bytes());
    }
}

/// A folder of the resource tree: header and list of (number, where it points).
fn folder(v: &mut Vec<u8>, entries: &[(u32, u32)]) {
    put(v, &[0, 0, 0, (entries.len() as u32) << 16]);
    for (id, target) in entries {
        put(v, &[*id, *target]);
    }
}

fn object(ico: &[u8]) -> Vec<u8> {
    const SUBFOLDER: u32 = 0x8000_0000;
    let n = read16(ico, 4) as usize;
    // The group is the .ico header, with each image's number instead of its position.
    let mut group = ico[..6].to_vec();
    let mut data: Vec<Vec<u8>> = Vec::new();
    for i in 0..n {
        let e = &ico[6 + i * 16..22 + i * 16];
        group.extend(&e[..12]);
        group.extend((i as u16 + 1).to_le_bytes());
        let (length, origin) = (read32(e, 8) as usize, read32(e, 12) as usize);
        data.push(ico[origin..origin + length].to_vec());
    }
    data.push(group);

    // Three-level tree: type, number and language. Each folder takes 16 + 8 per entry.
    let total = data.len() as u32;
    let n = n as u32;
    let (images, groups) = (32, 32 + 16 + 8 * n);
    let languages = groups + 24;
    let data_entries = languages + 24 * total;
    let contents = data_entries + 16 * total;
    let mut v = Vec::new();
    folder(
        &mut v,
        &[
            (TYPE_IMAGE, images | SUBFOLDER),
            (TYPE_GROUP, groups | SUBFOLDER),
        ],
    );
    let list: Vec<_> = (0..n)
        .map(|i| (i + 1, (languages + 24 * i) | SUBFOLDER))
        .collect();
    folder(&mut v, &list);
    folder(&mut v, &[(1, (languages + 24 * n) | SUBFOLDER)]);
    for i in 0..total {
        folder(&mut v, &[(0x409, data_entries + 16 * i)]);
    }
    let mut spot = contents;
    for d in &data {
        put(&mut v, &[spot, d.len() as u32, 0, 0]);
        spot += (d.len() as u32).next_multiple_of(8);
    }
    for d in &data {
        v.extend(d);
        v.resize(v.len().next_multiple_of(8), 0);
    }

    // COFF object file: header, one section, its address fixes and one symbol.
    let relocs = 60 + v.len() as u32;
    let symbols = relocs + 10 * total;
    let mut o = Vec::new();
    o.extend(0x8664u16.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    put(&mut o, &[0, symbols, 1, 0]);
    o.extend(b".rsrc\0\0\0");
    put(
        &mut o,
        &[0, 0, v.len() as u32, 60, relocs, 0, total, 0x4030_0040],
    );
    o.extend(v);
    for i in 0..total {
        // Type 3: the linker adds the section's final address to each entry.
        put(&mut o, &[data_entries + 16 * i, 0]);
        o.extend(3u16.to_le_bytes());
    }
    o.extend(b".rsrc\0\0\0");
    put(&mut o, &[0]);
    o.extend(1u16.to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend([3, 0]);
    put(&mut o, &[4]); // empty string table
    o
}
