// One Piece hover-reveal wallpaper.
//   (no args)  app window: preview, pick images, Apply / Remove
//   --run      headless wallpaper process (started by Apply and at login)
//   --quit     stop a running wallpaper process
#![windows_subsystem = "windows"]

mod common;
mod engine;
mod gdip;
mod pairs;
mod ui;
mod wallpaper;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--run") => wallpaper::run(),
        Some("--quit") => wallpaper::stop(),
        _ => ui::run(),
    }
}
