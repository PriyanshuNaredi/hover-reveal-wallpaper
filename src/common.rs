// Paths, settings and the default layers shared by the app window and the wallpaper process.
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::{Path, PathBuf}};

pub static DEFAULT_REST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/default_rest.jpg"));
pub static DEFAULT_REVEAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/default_reveal.jpg"));

pub const WND_CLASS: &str = "OnePieceWallpaperWnd";
pub const RUN_VALUE: &str = "OnePieceWallpaper";
pub const EXE_NAME: &str = "onepiece-wallpaper.exe";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn wide_path(p: &Path) -> Vec<u16> {
    OsStr::new(p).encode_wide().chain(Some(0)).collect()
}

pub fn install_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("OnePieceWallpaper")
}

/// Custom image kept by Apply, if any (`rest.img` / `reveal.img`): any format GDI+ reads.
pub fn custom_image(slot: usize) -> PathBuf {
    install_dir().join(if slot == 0 { "rest.img" } else { "reveal.img" })
}

pub struct Config {
    pub dark: u32, // 0..=60 percent
    pub fps: u32,
}

pub fn load_config() -> Config {
    let mut c = Config { dark: 30, fps: 30 };
    if let Ok(s) = std::fs::read_to_string(install_dir().join("config.ini")) {
        for line in s.lines() {
            match line.split_once('=') {
                Some(("dark", v)) => c.dark = v.trim().parse().unwrap_or(30).min(60),
                Some(("fps", v)) => c.fps = v.trim().parse().unwrap_or(30).clamp(10, 60),
                _ => {}
            }
        }
    }
    c
}

pub fn save_config(c: &Config) -> std::io::Result<()> {
    std::fs::write(install_dir().join("config.ini"), format!("dark={}\nfps={}\n", c.dark, c.fps))
}
