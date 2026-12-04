// The app window: live hover preview, pair library, switching settings, Apply / Remove.
use crate::{
    common::*,
    engine::Engine,
    gdip::{darken, Gdip, Src},
    pairs::{self, Library, Pair, DEFAULT_ID},
    wallpaper,
};
use std::{mem, os::windows::process::CommandExt, path::PathBuf, ptr};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*},
    UI::{Controls::Dialogs::*, Controls::*, Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};

const BG: u32 = 0x00F8F4F3; // COLORREF (BGR) for #F3F4F8
const ACCENT: u32 = 0x00DB5B3B; // #3B5BDB
const ACCENT_DOWN: u32 = 0x00B8402B;
static mut BG_BRUSH: HBRUSH = ptr::null_mut();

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
const ID_LIST: usize = 201;
const ID_DELETE: usize = 202;
const ID_EXPORT: usize = 203;
const ID_IMPORT: usize = 204;
const ID_SAVE: usize = 211;
const ID_MODE_OFF: usize = 220;
const ID_MODE_INT: usize = 221;
const ID_MODE_SCH: usize = 222;

enum Source {
    Default,
    Stored(String), // images inside a saved pair's folder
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
    lib: Library,
    pairs: Vec<Pair>,
    cfg: Config,
    // controls
    list: HWND,
    info: HWND,
    status: HWND,
    dark_label: HWND,
    bar: HWND,
    remove_btn: HWND,
    name: HWND,
    rotate: HWND,
    from: HWND,
    to: HWND,
    radio: [HWND; 3],
    minutes: HWND,
    shuffle: HWND,
    start: HWND,
    fade: HWND,
    hotkey: HWND,
}

static mut G: *mut Gui = ptr::null_mut();

fn msg(owner: HWND, text: &str) {
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide("Hover Wallpaper").as_ptr(), MB_OK | MB_ICONINFORMATION) };
}

fn ask(owner: HWND, text: &str, buttons: u32) -> i32 {
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide("Hover Wallpaper").as_ptr(), buttons | MB_ICONQUESTION) }
}

fn set_text(h: HWND, s: &str) {
    unsafe { SetWindowTextW(h, wide(s).as_ptr()) };
}

fn get_text(h: HWND) -> String {
    unsafe {
        let mut b = [0u16; 256];
        let n = GetWindowTextW(h, b.as_mut_ptr(), 256) as usize;
        String::from_utf16_lossy(&b[..n]).trim().to_string()
    }
}

fn checked(h: HWND) -> bool {
    unsafe { SendMessageW(h, 0x00F0 /* BM_GETCHECK */, 0, 0) == 1 }
}

fn set_checked(h: HWND, on: bool) {
    unsafe { SendMessageW(h, 0x00F1 /* BM_SETCHECK */, on as usize, 0) };
}

fn file_dialog(owner: HWND, save: bool, filter: &str, ext: &str, initial: &str) -> Option<PathBuf> {
    unsafe {
        let mut file = [0u16; 520];
        for (d, s) in file.iter_mut().zip(initial.encode_utf16().take(250)) {
            *d = s;
        }
        let filter: Vec<u16> = filter.encode_utf16().collect();
        let ext = wide(ext);
        let mut ofn: OPENFILENAMEW = mem::zeroed();
        ofn.lStructSize = mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.lpstrDefExt = ext.as_ptr();
        ofn.Flags = OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST };
        let ok = if save { GetSaveFileNameW(&mut ofn) } else { GetOpenFileNameW(&mut ofn) };
        if ok == 0 {
            return None;
        }
        let len = file.iter().position(|&c| c == 0).unwrap_or(0);
        Some(PathBuf::from(String::from_utf16_lossy(&file[..len])))
    }
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    if std::fs::canonicalize(a).ok().is_some() && std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok() {
        return true;
    }
    matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

impl Gui {
    fn load(&self, s: &Source, slot: usize) -> Option<Vec<u32>> {
        let [_, _, w, h] = self.rect;
        let (w, h) = (w as usize, h as usize);
        match s {
            Source::Default => self.gd.load(Src::Mem(if slot == 0 { DEFAULT_REST } else { DEFAULT_REVEAL }), w, h),
            Source::Stored(id) => self.gd.load(Src::File(&self.lib.image(id, slot)), w, h),
            Source::Pending(p) => self.gd.load(Src::File(p), w, h),
        }
    }

    fn describe(s: &Source) -> String {
        match s {
            Source::Default => "built-in".into(),
            Source::Stored(_) => "saved".into(),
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

    fn selected(&self) -> Option<&Pair> {
        let i = unsafe { SendMessageW(self.list, 0x0188 /* LB_GETCURSEL */, 0, 0) };
        self.pairs.get(i as usize)
    }

    /// Reload the pair list and select `id` (loading it into the editor).
    unsafe fn refresh_list(&mut self, id: &str) {
        self.pairs = self.lib.list();
        SendMessageW(self.list, 0x0184 /* LB_RESETCONTENT */, 0, 0);
        for p in &self.pairs {
            SendMessageW(self.list, 0x0180 /* LB_ADDSTRING */, 0, wide(&p.name).as_ptr() as isize);
        }
        let idx = self.pairs.iter().position(|p| p.id == id).unwrap_or(0);
        SendMessageW(self.list, 0x0186 /* LB_SETCURSEL */, idx, 0);
        self.load_selected();
    }

    /// Put the selected saved pair into the editor and preview.
    unsafe fn load_selected(&mut self) {
        let Some(p) = self.selected().cloned() else { return };
        self.src = if p.id == DEFAULT_ID { [Source::Default, Source::Default] } else { [Source::Stored(p.id.clone()), Source::Stored(p.id.clone())] };
        for slot in 0..2 {
            let px = self.load(&self.src[slot], slot).or_else(|| {
                self.src[slot] = Source::Default;
                self.load(&Source::Default, slot)
            });
            if let Some(px) = px {
                self.raw[slot] = px;
            }
        }
        self.dark = p.dark;
        SendMessageW(self.bar, 0x0405 /* TBM_SETPOS */, 1, p.dark as isize);
        set_text(self.name, &p.name);
        set_checked(self.rotate, p.rotate);
        set_text(self.from, &p.from.map(pairs::fmt_hm).unwrap_or_default());
        set_text(self.to, &p.to.map(pairs::fmt_hm).unwrap_or_default());
        self.refresh_info();
        self.rebuild();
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
        let Some(path) = file_dialog(self.hwnd, false, "Images\0*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff\0All files\0*.*\0\0", "", "") else { return };
        match self.load(&Source::Pending(path.clone()), slot) {
            Some(px) => {
                self.raw[slot] = px;
                self.src[slot] = Source::Pending(path);
                if get_text(self.name).eq_ignore_ascii_case("default") {
                    set_text(self.name, "My pair");
                }
                self.refresh_info();
                self.rebuild();
            }
            None => msg(self.hwnd, "That file could not be read as an image."),
        }
    }

    unsafe fn use_defaults(&mut self) {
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

    // ---- pairs ----

    fn working_pair(&self) -> Result<Pair, String> {
        let name = get_text(self.name);
        if name.is_empty() {
            return Err("Give the pair a name.".into());
        }
        let (f, t) = (get_text(self.from), get_text(self.to));
        let parse = |s: &str| if s.is_empty() { Ok(None) } else { pairs::parse_hm(s).map(Some).ok_or("Times must look like 06:00 (24-hour).".to_string()) };
        let (from, to) = (parse(&f)?, parse(&t)?);
        if from.is_some() != to.is_some() {
            return Err("Fill in both times of the schedule window, or neither.".into());
        }
        Ok(Pair { id: String::new(), name, dark: self.dark, rotate: checked(self.rotate), from, to })
    }

    /// Save the editor state as a pair (new or overwriting the one with the same name). Returns its id.
    unsafe fn save_working(&mut self) -> Result<String, String> {
        let mut p = self.working_pair()?;
        let plain = matches!(self.src, [Source::Default, Source::Default]);
        let id = if p.name.eq_ignore_ascii_case("default") {
            if !plain {
                return Err("The name \"Default\" is reserved for the built-in pair. Choose another name.".into());
            }
            DEFAULT_ID.to_string()
        } else if let Some(ex) = self.lib.find_by_name(&p.name) {
            ex.id
        } else {
            self.lib.unique_id(&p.name)
        };
        p.id = id.clone();
        if id == DEFAULT_ID {
            p.name = "Default".into();
        } else {
            std::fs::create_dir_all(self.lib.dir(&id)).map_err(|e| format!("Could not create the pair folder: {e}"))?;
            for slot in 0..2 {
                let dest = self.lib.image(&id, slot);
                let r = match &self.src[slot] {
                    Source::Pending(path) if std::fs::canonicalize(path).ok() == std::fs::canonicalize(&dest).ok() => Ok(()),
                    Source::Pending(path) => std::fs::copy(path, &dest).map(|_| ()),
                    Source::Stored(old) if *old == id => Ok(()),
                    Source::Stored(old) => std::fs::copy(self.lib.image(old, slot), &dest).map(|_| ()),
                    Source::Default => std::fs::write(&dest, if slot == 0 { DEFAULT_REST } else { DEFAULT_REVEAL }),
                };
                r.map_err(|e| format!("Could not save the image: {e}"))?;
            }
        }
        self.lib.save(&p).map_err(|e| format!("Could not save the pair: {e}"))?;
        self.refresh_list(&id);
        Ok(id)
    }

    unsafe fn delete_pair(&mut self) {
        let Some(p) = self.selected().cloned() else { return };
        if p.id == DEFAULT_ID {
            return msg(self.hwnd, "The built-in pair can't be deleted.");
        }
        if ask(self.hwnd, &format!("Delete the pair \"{}\"?", p.name), MB_YESNO) != IDYES {
            return;
        }
        if let Err(e) = self.lib.delete(&p.id) {
            return msg(self.hwnd, &format!("Could not delete: {e}"));
        }
        if self.cfg.active == p.id {
            self.cfg.active = DEFAULT_ID.into();
            let _ = save_config(&self.cfg);
        }
        self.refresh_list(DEFAULT_ID);
    }

    unsafe fn export_pair(&mut self) {
        let Some(p) = self.selected().cloned() else { return };
        let initial = format!("{}.hwpair", p.id);
        let Some(path) = file_dialog(self.hwnd, true, "Pair file\0*.hwpair\0\0", "hwpair", &initial) else { return };
        match self.lib.export(&p.id, &path) {
            Ok(()) => set_text(self.status, &format!("Exported \"{}\".", p.name)),
            Err(e) => msg(self.hwnd, &format!("Could not export: {e}")),
        }
    }

    unsafe fn import_pair(&mut self) {
        let Some(path) = file_dialog(self.hwnd, false, "Pair file\0*.hwpair\0\0", "hwpair", "") else { return };
        match self.lib.import(&path) {
            Ok(p) => {
                self.refresh_list(&p.id);
                set_text(self.status, &format!("Imported \"{}\".", p.name));
            }
            Err(e) => msg(self.hwnd, &format!("Could not import: {e}")),
        }
    }

    // ---- apply / remove ----

    fn read_global(&self) -> Result<Config, String> {
        let mut c = self.cfg.clone();
        c.mode = if checked(self.radio[1]) { Mode::Interval } else if checked(self.radio[2]) { Mode::Schedule } else { Mode::Off };
        match get_text(self.minutes).parse::<u32>() {
            Ok(m) if (1..=1440).contains(&m) => c.minutes = m,
            _ if c.mode == Mode::Interval => return Err("Minutes must be a number from 1 to 1440.".into()),
            _ => {}
        }
        c.shuffle = checked(self.shuffle);
        c.on_start = match unsafe { SendMessageW(self.start, 0x0147 /* CB_GETCURSEL */, 0, 0) } {
            1 => OnStart::Next,
            2 => OnStart::Random,
            _ => OnStart::Keep,
        };
        c.fade = checked(self.fade);
        c.hotkey = checked(self.hotkey);
        Ok(c)
    }

    unsafe fn apply(&mut self) {
        let id = match self.save_working() {
            Ok(id) => id,
            Err(e) => return msg(self.hwnd, &e),
        };
        let mut cfg = match self.read_global() {
            Ok(c) => c,
            Err(e) => return msg(self.hwnd, &e),
        };
        cfg.active = id;
        cfg.fps = load_config().fps;
        if let Err(e) = save_config(&cfg) {
            return msg(self.hwnd, &format!("Could not save settings: {e}"));
        }
        self.cfg = cfg;

        let dir = install_dir();
        let cur = std::env::current_exe().unwrap_or_default();
        let dest = dir.join(EXE_NAME);
        // Same program already running: just tell it to switch (instant, no restart).
        if wallpaper::is_running() && same_file(&cur, &dest) {
            wallpaper::send_reload();
            std::thread::sleep(std::time::Duration::from_millis(300));
            DestroyWindow(self.hwnd);
            return;
        }
        wallpaper::stop(); // unlock the exe before replacing it
        if !same_file(&cur, &dest) {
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
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if wallpaper::is_running() {
                DestroyWindow(self.hwnd); // done: close the app, the wallpaper keeps running
                return;
            }
        }
        msg(self.hwnd, "The wallpaper did not start. Try different images.");
    }

    unsafe fn remove(&mut self) {
        let a = ask(
            self.hwnd,
            "Remove the wallpaper from this PC?\n\nYes: also delete all saved pairs.\nNo: keep the saved pairs.",
            MB_YESNOCANCEL,
        );
        if a == IDCANCEL {
            return;
        }
        wallpaper::stop();
        RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr());
        let dir = install_dir();
        let cur = std::env::current_exe().unwrap_or_default();
        for f in ["config.ini", "rest.img", "reveal.img", EXE_NAME] {
            let p = dir.join(f);
            if !same_file(&p, &cur) || !p.exists() {
                let _ = std::fs::remove_file(&p);
            }
        }
        if a == IDYES {
            let _ = std::fs::remove_dir_all(dir.join("pairs"));
        }
        let _ = std::fs::remove_dir(&dir); // only succeeds when empty
        self.cfg = Config::default();
        self.refresh_list(DEFAULT_ID);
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
        // Labels and check boxes sit on the window background, not the default grey.
        (WM_CTLCOLORSTATIC, _) => {
            SetBkColor(wp as HDC, BG);
            BG_BRUSH as LRESULT
        }
        (WM_DRAWITEM, _) => {
            let d = &*(lp as *const DRAWITEMSTRUCT);
            let b = CreateSolidBrush(if d.itemState & ODS_SELECTED != 0 { ACCENT_DOWN } else { ACCENT });
            let pen = CreatePen(PS_NULL, 0, 0);
            let (op, ob) = (SelectObject(d.hDC, pen), SelectObject(d.hDC, b));
            FillRect(d.hDC, &d.rcItem, BG_BRUSH);
            RoundRect(d.hDC, d.rcItem.left, d.rcItem.top, d.rcItem.right + 1, d.rcItem.bottom + 1, 10, 10);
            SelectObject(d.hDC, op);
            SelectObject(d.hDC, ob);
            DeleteObject(pen);
            DeleteObject(b);
            SetBkMode(d.hDC, TRANSPARENT as i32);
            SetTextColor(d.hDC, 0x00FFFFFF);
            let mut r = d.rcItem;
            let t = wide("Apply wallpaper");
            DrawTextW(d.hDC, t.as_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            1
        }
        (WM_COMMAND, Some(g)) => {
            let (id, code) = (wp & 0xFFFF, (wp >> 16) & 0xFFFF);
            match id {
                ID_REST => g.pick(0),
                ID_REVEAL => g.pick(1),
                ID_RESET => g.use_defaults(),
                ID_APPLY => g.apply(),
                ID_REMOVE => g.remove(),
                ID_DELETE => g.delete_pair(),
                ID_EXPORT => g.export_pair(),
                ID_IMPORT => g.import_pair(),
                ID_SAVE => match g.save_working() {
                    Ok(_) => set_text(g.status, "Pair saved."),
                    Err(e) => msg(hwnd, &e),
                },
                ID_LIST if code == 1 /* LBN_SELCHANGE */ => g.load_selected(),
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
        BG_BRUSH = CreateSolidBrush(BG);
        let cls = wide("OnePieceWallpaperApp");
        let hinst = GetModuleHandleW(ptr::null());
        let wc = WNDCLASSW {
            style: CS_OWNDC,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hIcon: LoadIconW(hinst, 1 as *const u16),
            hbrBackground: BG_BRUSH,
            lpszClassName: cls.as_ptr(),
            ..mem::zeroed()
        };
        RegisterClassW(&wc);

        let screen = GetDC(ptr::null_mut());
        let dpi = GetDeviceCaps(screen, LOGPIXELSX as i32);
        ReleaseDC(ptr::null_mut(), screen);
        let sc = move |v: i32| v * dpi / 96;

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: sc(910), bottom: sc(700) };
        AdjustWindowRect(&mut r, style, 0);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let (sx, sy) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let hwnd = CreateWindowExW(0, cls.as_ptr(), wide("Hover Wallpaper").as_ptr(), style, ((sx - ww) / 2).max(0), ((sy - wh) / 2).max(0), ww, wh, ptr::null_mut(), ptr::null_mut(), hinst, ptr::null());
        if hwnd.is_null() {
            return;
        }

        let tab = WS_TABSTOP;
        let (push, chk, radio_s) = (BS_PUSHBUTTON as u32 | tab, BS_AUTOCHECKBOX as u32 | tab, BS_AUTORADIOBUTTON as u32 | tab);
        let edit = WS_BORDER | ES_AUTOHSCROLL as u32 | tab;
        ctl(hwnd, "STATIC", "Saved pairs", 0, 0, [20, 12, 200, 20], &sc);
        let list = ctl(hwnd, "LISTBOX", "", 1 /* LBS_NOTIFY */ | WS_BORDER | WS_VSCROLL | tab, ID_LIST, [20, 36, 210, 360], &sc);
        ctl(hwnd, "BUTTON", "Delete", push, ID_DELETE, [20, 404, 100, 28], &sc);
        ctl(hwnd, "BUTTON", "Export...", push, ID_EXPORT, [130, 404, 100, 28], &sc);
        ctl(hwnd, "BUTTON", "Import...", push, ID_IMPORT, [20, 438, 210, 28], &sc);
        ctl(hwnd, "STATIC", "Move the cursor over the preview. Pick images, adjust, then Apply.", 0, 0, [250, 12, 640, 20], &sc);
        let info = ctl(hwnd, "STATIC", "", 0, 0, [250, 402, 640, 20], &sc);
        ctl(hwnd, "BUTTON", "Resting image...", push, ID_REST, [250, 428, 190, 28], &sc);
        ctl(hwnd, "BUTTON", "Hover image...", push, ID_REVEAL, [450, 428, 190, 28], &sc);
        ctl(hwnd, "BUTTON", "Use defaults", push, ID_RESET, [650, 428, 130, 28], &sc);
        let dark_label = ctl(hwnd, "STATIC", "", 0, 0, [250, 474, 110, 20], &sc);
        let bar = ctl(hwnd, "msctls_trackbar32", "", TBS_HORZ as u32 | tab, ID_DARK, [365, 468, 300, 32], &sc);
        ctl(hwnd, "STATIC", "Pair name", 0, 0, [250, 510, 80, 20], &sc);
        let name = ctl(hwnd, "EDIT", "", edit, 210, [335, 506, 200, 24], &sc);
        ctl(hwnd, "BUTTON", "Save pair", push, ID_SAVE, [545, 504, 110, 28], &sc);
        let rotate = ctl(hwnd, "BUTTON", "Include in rotation", chk, 212, [665, 506, 220, 24], &sc);
        ctl(hwnd, "STATIC", "Schedule window", 0, 0, [250, 546, 110, 20], &sc);
        let from = ctl(hwnd, "EDIT", "", edit, 213, [365, 542, 60, 24], &sc);
        ctl(hwnd, "STATIC", "to", 0, 0, [433, 546, 20, 20], &sc);
        let to = ctl(hwnd, "EDIT", "", edit, 214, [458, 542, 60, 24], &sc);
        ctl(hwnd, "STATIC", "24-hour, e.g. 06:00 to 18:00 (optional)", 0, 0, [530, 546, 360, 20], &sc);

        ctl(hwnd, "STATIC", "Switch pairs:", 0, 0, [20, 590, 100, 20], &sc);
        let r0 = ctl(hwnd, "BUTTON", "Off", radio_s | WS_GROUP, ID_MODE_OFF, [125, 588, 55, 24], &sc);
        let r1 = ctl(hwnd, "BUTTON", "Every", radio_s, ID_MODE_INT, [185, 588, 70, 24], &sc);
        let minutes = ctl(hwnd, "EDIT", "", edit, 225, [260, 588, 50, 24], &sc);
        ctl(hwnd, "STATIC", "min", 0, 0, [316, 592, 30, 20], &sc);
        let shuffle = ctl(hwnd, "BUTTON", "Shuffle", chk, 226, [350, 588, 80, 24], &sc);
        let r2 = ctl(hwnd, "BUTTON", "By time of day (schedule windows)", radio_s, ID_MODE_SCH, [440, 588, 260, 24], &sc);
        ctl(hwnd, "STATIC", "At start:", 0, 0, [20, 628, 70, 20], &sc);
        let start = ctl(hwnd, "COMBOBOX", "", 3 /* CBS_DROPDOWNLIST */ | WS_VSCROLL | tab, 230, [95, 624, 140, 120], &sc);
        for t in ["Keep current", "Next pair", "Random pair"] {
            SendMessageW(start, 0x0143 /* CB_ADDSTRING */, 0, wide(t).as_ptr() as isize);
        }
        let fade = ctl(hwnd, "BUTTON", "Crossfade", chk, 231, [250, 626, 110, 24], &sc);
        let hotkey = ctl(hwnd, "BUTTON", "Hotkey Ctrl+Alt+N = next pair", chk, 232, [370, 626, 250, 24], &sc);
        let status = ctl(hwnd, "STATIC", "", 0, 0, [20, 666, 330, 22], &sc);
        ctl(hwnd, "BUTTON", "Apply wallpaper", BS_OWNERDRAW as u32 | tab, ID_APPLY, [640, 658, 150, 34], &sc);
        let remove_btn = ctl(hwnd, "BUTTON", "Remove", push, ID_REMOVE, [800, 658, 90, 34], &sc);

        let mut ncm: NONCLIENTMETRICSW = mem::zeroed();
        ncm.cbSize = mem::size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as *mut _, 0);
        let font = CreateFontIndirectW(&ncm.lfMessageFont);
        let mut child = GetWindow(hwnd, GW_CHILD);
        while !child.is_null() {
            SendMessageW(child, WM_SETFONT, font as usize, 1);
            child = GetWindow(child, GW_HWNDNEXT);
        }
        SendMessageW(bar, 0x0406 /* TBM_SETRANGE */, 1, (60 << 16) as isize);

        let lib = Library::new(install_dir());
        let cfg = load_config();
        set_checked([r0, r1, r2][cfg.mode as usize], true);
        set_text(minutes, &cfg.minutes.to_string());
        set_checked(shuffle, cfg.shuffle);
        SendMessageW(start, 0x014E /* CB_SETCURSEL */, cfg.on_start as usize, 0);
        set_checked(fade, cfg.fade);
        set_checked(hotkey, cfg.hotkey);

        let rect = [sc(250), sc(36), sc(640), sc(360)];
        let dc = GetDC(hwnd);
        let mut gui = Box::new(Gui {
            hwnd,
            dc,
            gd: Gdip::new(),
            eng: None,
            rect,
            raw: [Vec::new(), Vec::new()],
            src: [Source::Default, Source::Default],
            dark: 30,
            fast: false,
            lib,
            pairs: Vec::new(),
            cfg: cfg.clone(),
            list,
            info,
            status,
            dark_label,
            bar,
            remove_btn,
            name,
            rotate,
            from,
            to,
            radio: [r0, r1, r2],
            minutes,
            shuffle,
            start,
            fade,
            hotkey,
        });
        // The built-in layers must load or there is nothing to show.
        for slot in 0..2 {
            match gui.load(&Source::Default, slot) {
                Some(px) => gui.raw[slot] = px,
                None => return,
            }
        }
        G = Box::into_raw(gui);
        let g = &mut *G;
        ShowWindow(hwnd, SW_SHOW);
        g.refresh_list(&cfg.active);
        g.refresh_status();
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
