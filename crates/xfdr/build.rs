//! Puts the built web interface (`assets/web`) into the binary.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { walk(&p, out) } else { out.push(p) }
    }
}

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it")).join("assets/web");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    walk(&root, &mut files);
    files.sort();
    let mut code = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for f in &files {
        let name = f.strip_prefix(&root).expect("inside").to_string_lossy().replace('\\', "/");
        writeln!(code, "    ({name:?}, include_bytes!({:?})),", f.display().to_string()).expect("a string");
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets it")).join("assets.rs");
    std::fs::write(out, code).expect("OUT_DIR is writable");

    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let res = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets it")).join("xfdr.res");
        std::fs::write(&res, resources(&std::fs::read("assets/icon.ico").expect("the icon"))).expect("OUT_DIR is writable");
        println!("cargo:rustc-link-arg-bins={}", res.display());
        // Libraries of the system are taken from its own folder only, never
        // from the one this program lies in: it may be Downloads.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}

/// Icon, version and manifest of the .exe as a compiled resource file: the
/// linker takes it as it is, so no resource compiler is needed.
fn resources(ico: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    add(&mut out, 0, 0, &[]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = &ico[6 + i * 16..22 + i * 16];
        let num = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().expect("four")) as usize;
        add(&mut out, 3, i as u16 + 1, &ico[num(12)..num(12) + num(8)]);
        group.extend(&e[..12]);
        group.extend((i as u16 + 1).to_le_bytes());
    }
    add(&mut out, 14, 1, &group);
    add(&mut out, 16, 1, &version());
    add(&mut out, 24, 1, MANIFEST.as_bytes());
    out
}

/// `consoleAllocationPolicy`: a double click shows the window of the program and
/// no console. Windows before 11 24H2 does not know it, see `console.rs`.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    <consoleAllocationPolicy xmlns="http://schemas.microsoft.com/SMI/2024/WindowsSettings">detached</consoleAllocationPolicy>
  </windowsSettings></application>
  <dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
</assembly>"#;

fn align(v: &mut Vec<u8>) {
    v.resize(v.len().next_multiple_of(4), 0);
}

fn add(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for v in [0xffff, kind, 0xffff, id, 0, 0, if kind == 0 { 0 } else { 0x1030 }, if kind == 0 { 0 } else { 0x0409 }, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(data);
    align(out);
}

/// A node of the version resource: length, length of the value, kind, name,
/// value, children.
fn node(name: &str, value: &[u8], text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend(((if text { value.len() / 2 } else { value.len() }) as u16).to_le_bytes());
    v.extend((text as u16).to_le_bytes());
    v.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    align(&mut v);
    v.extend(value);
    for c in children {
        align(&mut v);
        v.extend(c);
    }
    let len = v.len() as u16;
    v[..2].copy_from_slice(&len.to_le_bytes());
    v
}

fn version() -> Vec<u8> {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let n = |k: &str| env(k).parse::<u32>().unwrap_or(0);
    let (hi, lo) = (n("CARGO_PKG_VERSION_MAJOR") << 16 | n("CARGO_PKG_VERSION_MINOR"), n("CARGO_PKG_VERSION_PATCH") << 16);
    let fixed: Vec<u8> = [0xfeef_04bd, 0x0001_0000, hi, lo, hi, lo, 0x3f, 0, 0x0004_0004, 1, 0, 0, 0].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
    let version = env("CARGO_PKG_VERSION");
    let strings: Vec<_> = [
        ("CompanyName", "XfeaturesGroup"),
        ("FileDescription", "Xfeatures Disk Recovery"),
        ("FileVersion", &version),
        ("InternalName", "xfdr"),
        ("LegalCopyright", "XfeaturesGroup, MIT OR Apache-2.0"),
        ("OriginalFilename", "xfdr.exe"),
        ("ProductName", "Xfeatures Disk Recovery"),
        ("ProductVersion", &version),
    ]
    .iter()
    .map(|(k, v)| node(k, &v.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>(), true, &[]))
    .collect();
    let table = node("StringFileInfo", &[], true, &[node("040904b0", &[], true, &strings)]);
    let lang = node("VarFileInfo", &[], true, &[node("Translation", &[0x09, 0x04, 0xb0, 0x04], false, &[])]);
    node("VS_VERSION_INFO", &fixed, false, &[table, lang])
}
