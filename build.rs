use std::{env, fs, path::Path};

fn main() {
    // Win8+ compatibility is required for layered child windows (wallpaper window lives under Progman).
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:app.manifest");

    // App/tray icon (resource id 1).
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().unwrap();

    // Default layers: use assets/private/* (git-ignored, local-only art) when present, else the placeholders.
    let out = env::var("OUT_DIR").unwrap();
    for name in ["default_rest.jpg", "default_reveal.jpg"] {
        let private = Path::new("assets/private").join(name);
        let src = if private.exists() { private } else { Path::new("assets").join(name) };
        println!("cargo:rerun-if-changed={}", src.display());
        println!("cargo:rerun-if-changed=assets/private");
        fs::copy(&src, Path::new(&out).join(name)).expect("copy default image");
    }
}
