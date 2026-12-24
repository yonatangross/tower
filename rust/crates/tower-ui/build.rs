//! Product marks belong to their owners. A private build can supply a local
//! SVG directory. Public builds retain the same labels without bundling art.
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/panel.html");
    println!("cargo:rerun-if-env-changed=TOWER_BRAND_MARKS_DIR");
    let mut css = String::new();
    if let Some(dir) = env::var_os("TOWER_BRAND_MARKS_DIR").map(PathBuf::from) {
        println!("cargo:rerun-if-changed={}", dir.display());
        for key in [
            "claude",
            "codex",
            "agy",
            "devin",
            "cursor",
            "openrouter",
            "pi",
            "muse",
            "typesafe",
        ] {
            let file = dir.join(format!("{key}.svg"));
            if !file.exists() {
                continue;
            }
            let bytes = fs::read(file).expect("read local mark");
            let encoded: String = bytes.iter().map(|b| format!("%{b:02X}")).collect();
            css.push_str(&format!(
                ".mark.{key}{{display:block;--logo:url(data:image/svg+xml,{encoded})}}\n"
            ));
        }
    }
    let page = fs::read_to_string("assets/panel.html").expect("panel template");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("panel.html");
    fs::write(output, page.replace("/* local marks */", &css)).expect("embed panel");
}
