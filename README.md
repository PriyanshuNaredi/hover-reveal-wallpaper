# Hover-reveal wallpaper (Rust, Win32, no GPU)

Double-click `onepiece-wallpaper.exe`: preview with the live hover effect, pick your own resting and hover image
(JPG/PNG/BMP/GIF/TIFF), set darkness, press **Apply wallpaper**. The window closes; a small background process
(about 26 MB, 0% CPU when the cursor is still) draws the wallpaper behind your icons and restarts at login.
Open the exe again and press **Remove** to stop it, delete the login entry and the files it saved.

- Files: `%LOCALAPPDATA%\OnePieceWallpaper` (copy of the exe, `config.ini`, `rest.img`, `reveal.img`). Login entry: HKCU Run `OnePieceWallpaper`.
- Command line: `--run` wallpaper process, `--quit` stop it. Frame rate: `fps=` in `config.ini` (10-60, default 30).
- Build: `cargo build --release` (MSVC build tools). Releases are built by GitHub Actions: push a tag like `v0.2.1` and the exe is attached to a release.
- The repo ships neutral placeholder images (`assets/default_*.jpg`) as the defaults; pick your own two images in the app.
  To bake your own defaults into a local build, drop `default_rest.jpg` / `default_reveal.jpg` into `assets/private/` (git-ignored).
- Primary monitor only. If the screen resolution changes the wallpaper process exits; open the app and Apply again.
- Windows 11 24H2 verified; the older-shell code path (pre-24H2) is untested.
