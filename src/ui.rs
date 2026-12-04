// The app window: live hover preview, two image pickers, darkness slider, Apply / Remove.
use crate::{
    common::*,
    engine::Engine,
    gdip::{darken, Gdip, Src},
    wallpaper,
};
use std::{mem, os::windows::process::CommandExt, path::PathBuf, ptr};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*},
    UI::{
        Input::KeyboardAndMouse::EnableWindow,
        Controls::Dialogs::*,
        Controls::*,
        WindowsAndMessaging::*,
    },
};

const TIMER: usize = 1;
const IDLE_MS: u32 = 100;
const FAST_MS: u32 = 33;
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

const ID_REST: usize = 101;
const ID_REVEAL: usize = 102;
const ID_RESET: usize = 103;
const ID_DARK: usize = 104;
const ID_APPLY: usize = 105;
const ID_REMOVE: usize = 106;

enum Source {
    Default,
    Existing, // image saved by an earlier Apply
    Pending(PathBuf),
}

struct Gui {
    hwnd: HWND,
    dc: HDC,
    gd: Gdip,
    eng: Option<Engine>,
    rect: [i32; 4], // preview x, y, w, h in client pixels
    raw: [Vec<u32>; 2], // undarkened preview-size layers
    src: [Source; 2],
    dark: u32,
    fast: bool,
    info: HWND,
    status: HWND,
    dark_label: HWND,
    bar: HWND,
    remove_btn: HWND,
}

static mut G: *mut Gui = ptr::null_mut();

fn msg(owner: HWND, text: &str) {
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide("Hover Wallpaper").as_ptr(), MB_OK | MB_ICONINFORMATION) };
}

fn set_text(h: HWND, s: &str) {
    unsafe { SetWindowTextW(h, wide(s).as_ptr()) };
}

impl Gui {
    fn load(&self, s: &Source, slot: usize) -> Option<Vec<u32>> {
        let [_, _, w, h] = self.rect;
        let (w, h) = (w as usize, h as usize);
        match s {
            Source::Default => self.gd.load(Src::Mem(if slot == 0 { DEFAULT_REST } else { DEFAULT_REVEAL }), w, h),
            Source::Existing => self.gd.load(Src::File(&custom_image(slot)), w, h),
            Source::Pending(p) => self.gd.load(Src::File(p), w, h),
        }
    }

    fn describe(s: &Source) -> String {
        match s {
            Source::Default => "built-in".into(),
            Source::Existing => "saved image".into(),
            Source::Pending(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    fn refresh_info(&self) {
        set_text(self.info, &format!("Resting: {}      Hover: {}", Self::describe(&self.src[0]), Self::describe(&self.src[1])));
        set_text(self.dark_label, &format!("Darkness {}%", self.dark));
    }

    fn refresh_status(&self) {
        let on = wallpaper::is_running();
        set_text(self.status, if on { "Wallpaper is active." } else { "Wallpaper is not active." });
        unsafe { EnableWindow(self.remove_btn, (on || install_dir().exists()) as i32) };
    }

    /// Rebuild the preview layers from `raw` (cheap) and repaint.
    unsafe fn rebuild(&mut self) {
        let mut a = self.raw[0].clone();
        let mut b = self.raw[1].clone();
        darken(&mut a, self.dark);
        darken(&mut b, self.dark);
        let [x, y, w, h] = self.rect;
        match &mut self.eng {
            Some(e) => e.set_layers(a, b),
            None => self.eng = Engine::new(self.dc, w, h, a, b, 30, (w.min(h) as f32 * 0.24).max(40.0)),
        }
        if let Some(e) = &self.eng {
            e.present(self.dc, x, y, [0, 0, w, h]);
        }
    }

    unsafe fn pick(&mut self, slot: usize) {
        let mut file = [0u16; 520];
        let filter = "Images\0*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff\0All files\0*.*\0\0".encode_utf16().collect::<Vec<u16>>();
        let mut ofn: OPENFILENAMEW = mem::zeroed();
        ofn.lStructSize = mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = self.hwnd;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR;
        if GetOpenFileNameW(&mut ofn) == 0 {
            return;
        }
        let len = file.iter().position(|&c| c == 0).unwrap_or(0);
        let path = PathBuf::from(String::from_utf16_lossy(&file[..len]));
        match self.load(&Source::Pending(path.clone()), slot) {
            Some(px) => {
                self.raw[slot] = px;
                self.src[slot] = Source::Pending(path);
                self.refresh_info();
                self.rebuild();
            }
            None => msg(self.hwnd, "That file could not be read as an image."),
        }
    }

    unsafe fn reset(&mut self) {
        for slot in 0..2 {
            self.src[slot] = Source::Default;
            if let Some(px) = self.load(&Source::Default, slot) {
                self.raw[slot] = px;
            }
        }
        self.refresh_info();
        self.rebuild();
    }

    unsafe fn tick(&mut self) {
        let Some(e) = self.eng.as_mut() else { return };
        let [x, y, w, h] = self.rect;
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        ScreenToClient(self.hwnd, &mut p);
        let (cx, cy) = (p.x - x, p.y - y);
        let inside = cx >= 0 && cy >= 0 && cx < w && cy < h && IsIconic(self.hwnd) == 0;
        let moving = e.step(if inside { Some((cx as f32, cy as f32)) } else { None });
        for r in &e.out {
            e.present(self.dc, x, y, *r);
        }
        if moving != self.fast {
            self.fast = moving;
            SetTimer(self.hwnd, TIMER, if moving { FAST_MS } else { IDLE_MS }, None);
        }
    }

    unsafe fn apply(&mut self) {
        let dir = install_dir();
        let cur = std::env::current_exe().unwrap_or_default();
        let dest = dir.join(EXE_NAME);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return msg(self.hwnd, &format!("Could not create {}: {e}", dir.display()));
        }
        wallpaper::stop(); // unlock files before replacing them
        for slot in 0..2 {
            let target = custom_image(slot);
            let r = match &self.src[slot] {
                Source::Default => {
                    let _ = std::fs::remove_file(&target);
                    Ok(0)
                }
                Source::Pending(p) => std::fs::copy(p, &target),
                Source::Existing => Ok(0),
            };
            if let Err(e) = r {
                return msg(self.hwnd, &format!("Could not save image: {e}"));
            }
            if matches!(self.src[slot], Source::Pending(_)) {
                self.src[slot] = Source::Existing;
            }
        }
        let fps = load_config().fps;
        if let Err(e) = save_config(&Config { dark: self.dark, fps }) {
            return msg(self.hwnd, &format!("Could not save settings: {e}"));
        }
        let same = std::fs::canonicalize(&cur).ok() == std::fs::canonicalize(&dest).ok();
        if !same {
            if let Err(e) = std::fs::copy(&cur, &dest) {
                return msg(self.hwnd, &format!("Could not install the wallpaper program: {e}"));
            }
        }
        let value = wide(&format!("\"{}\" --run", dest.display()));
        RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr(), REG_SZ, value.as_ptr() as *const _, (value.len() * 2) as u32);
        // DETACHED_PROCESS | CREATE_NO_WINDOW: the wallpaper outlives this window.
        if let Err(e) = std::process::Command::new(&dest).arg("--run").creation_flags(0x0000_0008 | 0x0800_0000).spawn() {
            return msg(self.hwnd, &format!("Could not start the wallpaper: {e}"));
        }
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if wallpaper::is_running() {
                DestroyWindow(self.hwnd); // done: close the app, the wallpaper keeps running
                return;
            }
        }
        msg(self.hwnd, "The wallpaper did not start. Try a different image.");
    }

    unsafe fn remove(&mut self) {
        wallpaper::stop();
        RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr());
        let dir = install_dir();
        let cur = std::env::current_exe().unwrap_or_default();
        for f in ["rest.img", "reveal.img", "config.ini", EXE_NAME] {
            let p = dir.join(f);
            if std::fs::canonicalize(&p).ok() != std::fs::canonicalize(&cur).ok() {
                let _ = std::fs::remove_file(&p);
            }
        }
        let _ = std::fs::remove_dir(&dir); // only succeeds when empty
        self.reset();
        self.refresh_status();
    }
}

unsafe fn ctl(parent: HWND, class: &str, text: &str, style: u32, id: usize, r: [i32; 4], s: &dyn Fn(i32) -> i32) -> HWND {
    CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        s(r[0]),
        s(r[1]),
        s(r[2]),
        s(r[3]),
        parent,
        id as HMENU,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    )
}

unsafe extern "system" fn wndproc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let g = if G.is_null() { None } else { Some(&mut *G) };
    match (m, g) {
        (WM_TIMER, Some(g)) => {
            g.tick();
            0
        }
        (WM_PAINT, g) => {
            let mut ps: PAINTSTRUCT = mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            if let Some(Gui { eng: Some(e), rect, .. }) = g {
                e.present(dc, rect[0], rect[1], [0, 0, rect[2], rect[3]]);
            }
            EndPaint(hwnd, &ps);
            0
        }
        (WM_COMMAND, Some(g)) => {
            match wp & 0xFFFF {
                ID_REST => g.pick(0),
                ID_REVEAL => g.pick(1),
                ID_RESET => g.reset(),
                ID_APPLY => g.apply(),
                ID_REMOVE => g.remove(),
                _ => {}
            }
            0
        }
        (WM_HSCROLL, Some(g)) => {
            g.dark = SendMessageW(g.bar, 0x0400 /* TBM_GETPOS */, 0, 0) as u32;
            g.refresh_info();
            g.rebuild();
            0
        }
        (WM_DESTROY, _) => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

pub fn run() {
    unsafe {
        InitCommonControlsEx(&INITCOMMONCONTROLSEX { dwSize: mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_BAR_CLASSES });
        let cls = wide("OnePieceWallpaperApp");
        let hinst = GetModuleHandleW(ptr::null());
        let wc = WNDCLASSW {
            style: CS_OWNDC,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
            lpszClassName: cls.as_ptr(),
            ..mem::zeroed()
        };
        RegisterClassW(&wc);

        let screen = GetDC(ptr::null_mut());
        let dpi = GetDeviceCaps(screen, LOGPIXELSX as i32);
        ReleaseDC(ptr::null_mut(), screen);
        let sc = move |v: i32| v * dpi / 96;

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: sc(680), bottom: sc(560) };
        AdjustWindowRect(&mut r, style, 0);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let (sx, sy) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(0, cls.as_ptr(), wide("Hover Wallpaper").as_ptr(), style, (sx - ww) / 2, (sy - wh) / 2, ww, wh, ptr::null_mut(), ptr::null_mut(), hinst, ptr::null());
        if hwnd.is_null() {
            return;
        }

        ctl(hwnd, "STATIC", "Move the cursor over the preview. Pick your two images, then press Apply.", 0, 0, [20, 12, 640, 20], &sc);
        let info = ctl(hwnd, "STATIC", "", 0, 0, [20, 402, 640, 20], &sc);
        let b1 = ctl(hwnd, "BUTTON", "Resting image...", BS_PUSHBUTTON as u32 | WS_TABSTOP, ID_REST, [20, 428, 200, 30], &sc);
        let b2 = ctl(hwnd, "BUTTON", "Hover image...", BS_PUSHBUTTON as u32 | WS_TABSTOP, ID_REVEAL, [230, 428, 200, 30], &sc);
        let b3 = ctl(hwnd, "BUTTON", "Use defaults", BS_PUSHBUTTON as u32 | WS_TABSTOP, ID_RESET, [440, 428, 140, 30], &sc);
        let dark_label = ctl(hwnd, "STATIC", "", 0, 0, [20, 474, 110, 20], &sc);
        let bar = ctl(hwnd, "msctls_trackbar32", "", TBS_HORZ as u32 | WS_TABSTOP, ID_DARK, [135, 468, 300, 32], &sc);
        let status = ctl(hwnd, "STATIC", "", 0, 0, [20, 520, 330, 22], &sc);
        let apply_btn = ctl(hwnd, "BUTTON", "Apply wallpaper", BS_DEFPUSHBUTTON as u32 | WS_TABSTOP, ID_APPLY, [370, 512, 150, 36], &sc);
        let remove_btn = ctl(hwnd, "BUTTON", "Remove", BS_PUSHBUTTON as u32 | WS_TABSTOP, ID_REMOVE, [530, 512, 130, 36], &sc);

        let mut ncm: NONCLIENTMETRICSW = mem::zeroed();
        ncm.cbSize = mem::size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as *mut _, 0);
        let font = CreateFontIndirectW(&ncm.lfMessageFont);
        for c in [info, b1, b2, b3, dark_label, status, apply_btn, remove_btn] {
            SendMessageW(c, WM_SETFONT, font as usize, 1);
        }
        // the hint line has no handle kept; set the font through the child list
        let mut child = GetWindow(hwnd, GW_CHILD);
        while !child.is_null() {
            SendMessageW(child, WM_SETFONT, font as usize, 1);
            child = GetWindow(child, GW_HWNDNEXT);
        }
        SendMessageW(bar, 0x0406 /* TBM_SETRANGE */, 1, (60 << 16) as isize);
        let cfg = load_config();
        SendMessageW(bar, 0x0405 /* TBM_SETPOS */, 1, cfg.dark as isize);

        let rect = [sc(20), sc(36), sc(640), sc(360)];
        let dc = GetDC(hwnd);
        let src = |slot| if custom_image(slot).exists() { Source::Existing } else { Source::Default };
        let mut gui = Box::new(Gui {
            hwnd,
            dc,
            gd: Gdip::new(),
            eng: None,
            rect,
            raw: [Vec::new(), Vec::new()],
            src: [src(0), src(1)],
            dark: cfg.dark,
            fast: false,
            info,
            status,
            dark_label,
            bar,
            remove_btn,
        });
        for slot in 0..2 {
            let loaded = gui.load(&gui.src[slot], slot).or_else(|| {
                gui.src[slot] = Source::Default;
                gui.load(&Source::Default, slot)
            });
            match loaded {
                Some(px) => gui.raw[slot] = px,
                None => return,
            }
        }
        G = Box::into_raw(gui);
        let g = &mut *G;
        g.refresh_info();
        g.refresh_status();
        ShowWindow(hwnd, SW_SHOW);
        g.rebuild();
        SetTimer(hwnd, TIMER, IDLE_MS, None);

        let mut m: MSG = mem::zeroed();
        while GetMessageW(&mut m, ptr::null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
