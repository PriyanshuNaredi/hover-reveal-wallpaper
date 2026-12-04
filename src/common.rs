// Paths, settings and the default layers shared by the app window and the wallpaper process.
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::{Path, PathBuf}};

pub static DEFAULT_REST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/default_rest.jpg"));
pub static DEFAULT_REVEAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/default_reveal.jpg"));

pub const WND_CLASS: &str = "OnePieceWallpaperWnd";
pub const CTL_CLASS: &str = "OnePieceWallpaperCtl";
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

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Off,
    Interval,
    Schedule,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum OnStart {
    Keep,
    Next,
    Random,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: u32,
    pub active: String, // id of the pair on screen
    pub mode: Mode,
    pub minutes: u32, // interval rotation period, 1..=1440
    pub shuffle: bool,
    pub on_start: OnStart,
    pub fade: bool,
    pub hotkey: bool, // Ctrl+Alt+N = next pair
}

impl Default for Config {
    fn default() -> Config {
        Config { fps: 30, active: "default".into(), mode: Mode::Off, minutes: 30, shuffle: false, on_start: OnStart::Keep, fade: true, hotkey: true }
    }
}

impl Config {
    pub fn parse(s: &str) -> Config {
        let mut c = Config::default();
        for line in s.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "fps" => c.fps = v.parse().unwrap_or(30).clamp(10, 60),
                "active" => c.active = v.to_string(),
                "mode" => c.mode = match v { "interval" => Mode::Interval, "schedule" => Mode::Schedule, _ => Mode::Off },
                "minutes" => c.minutes = v.parse().unwrap_or(30).clamp(1, 1440),
                "shuffle" => c.shuffle = v == "1",
                "on_start" => c.on_start = match v { "next" => OnStart::Next, "random" => OnStart::Random, _ => OnStart::Keep },
                "fade" => c.fade = v != "0",
                "hotkey" => c.hotkey = v != "0",
                _ => {}
            }
        }
        c
    }

    pub fn serialize(&self) -> String {
        let mode = match self.mode { Mode::Off => "off", Mode::Interval => "interval", Mode::Schedule => "schedule" };
        let on_start = match self.on_start { OnStart::Keep => "keep", OnStart::Next => "next", OnStart::Random => "random" };
        format!(
            "fps={}\nactive={}\nmode={}\nminutes={}\nshuffle={}\non_start={}\nfade={}\nhotkey={}\n",
            self.fps, self.active, mode, self.minutes, self.shuffle as u8, on_start, self.fade as u8, self.hotkey as u8
        )
    }
}

pub fn load_config() -> Config {
    std::fs::read_to_string(install_dir().join("config.ini")).map(|s| Config::parse(&s)).unwrap_or_default()
}

pub fn save_config(c: &Config) -> std::io::Result<()> {
    std::fs::create_dir_all(install_dir())?;
    std::fs::write(install_dir().join("config.ini"), c.serialize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip() {
        let c = Config { fps: 20, active: "sunset".into(), mode: Mode::Schedule, minutes: 90, shuffle: true, on_start: OnStart::Random, fade: false, hotkey: false };
        let d = Config::parse(&c.serialize());
        assert_eq!(c.serialize(), d.serialize());
        assert_eq!(d.mode, Mode::Schedule);
        assert_eq!(d.minutes, 90);
    }

    #[test]
    fn config_clamps_and_ignores_junk() {
        let c = Config::parse("fps=999\nminutes=0\nmode=banana\nnonsense\n=\n");
        assert_eq!((c.fps, c.minutes, c.mode), (60, 1, Mode::Off));
    }
}
