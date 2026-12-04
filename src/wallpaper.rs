// Headless wallpaper process (`--run`).
//   wallpaper window: child of the desktop, behind the icons, painted by the engine
//   control window:   message-only; owns timers, tray icon, hotkey and the commands other processes send
use crate::{
    common::*,
    engine::Engine,
    gdip::{darken, Gdip, Src},
    pairs::{self, Library, Pair, DEFAULT_ID},
};
use std::{mem, ptr};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetLocalTime, Threading::CreateMutexW},
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

const T_FRAME: usize = 1;
const T_ROTATE: usize = 2;
const T_SCHEDULE: usize = 3;
const T_FADE: usize = 4;
const IDLE_MS: u32 = 200;
const WM_RELOAD: u32 = WM_APP + 1; // re-read config.ini and switch to its active pair
const WM_NEXT: u32 = WM_APP + 2;
const WM_TRAY: u32 = WM_APP + 3;
const HOTKEY_ID: i32 = 1;
const TRAY_ID: u32 = 1;
const CMD_NEXT: usize = 900;
const CMD_OPEN: usize = 901;
const CMD_EXIT: usize = 902;
const CMD_PAIR: usize = 1000; // + index into the pair list

struct App {
    ctl: HWND,
    wp: HWND,
    dc: HDC,
    eng: Option<Engine>, // None only until the windows exist
    w: i32,
    h: i32,
    cfg: Config,
    lib: Library,
    cur: String,
    fast: bool,
    rng: u64,
    icon: HICON,
    taskbar_msg: u32,
}

static mut APP: *mut App = ptr::null_mut();

fn now_minutes() -> u32 {
    let t = unsafe {
        let mut t = mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    t.wHour as u32 * 60 + t.wMinute as u32
}

impl App {
    fn rand(&mut self) -> u64 {
        // xorshift64*: plenty for picking a wallpaper
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pairs(&self) -> Vec<Pair> {
        self.lib.list()
    }

    /// Pairs that take part in rotation; everything if none is ticked.
    fn pool(&self) -> Vec<Pair> {
        let all = self.pairs();
        let ticked: Vec<Pair> = all.iter().filter(|p| p.rotate).cloned().collect();
        if ticked.is_empty() { all } else { ticked }
    }

    fn pick_next(&mut self, random: bool) -> Option<String> {
        let pool = self.pool();
        if pool.len() < 2 {
            return None;
        }
        if random || self.cfg.shuffle {
            let others: Vec<&Pair> = pool.iter().filter(|p| p.id != self.cur).collect();
            return Some(others[(self.rand() % others.len() as u64) as usize].id.clone());
        }
        let i = pool.iter().position(|p| p.id == self.cur).map_or(0, |i| i + 1);
        Some(pool[i % pool.len()].id.clone())
    }

    unsafe fn switch(&mut self, id: &str) {
        if id == self.cur {
            return;
        }
        let Some((rest, reveal)) = load_layers(&self.lib, id, self.w as usize, self.h as usize) else { return };
        let (dc, ctl, fps, fade, w, h) = (self.dc, self.ctl, self.cfg.fps, self.cfg.fade, self.w, self.h);
        let eng = self.eng.as_mut().unwrap();
        if fade {
            eng.begin_fade(rest, reveal, (fps * 6 / 10).max(4));
            SetTimer(ctl, T_FADE, 1000 / fps, None);
        } else {
            eng.set_layers(rest, reveal);
            eng.present(dc, 0, 0, [0, 0, w, h]);
        }
        self.cur = id.to_string();
        self.cfg.active = self.cur.clone();
        let _ = save_config(&self.cfg);
        self.update_tip();
    }

    unsafe fn arm_timers(&mut self) {
        KillTimer(self.ctl, T_ROTATE);
        KillTimer(self.ctl, T_SCHEDULE);
        match self.cfg.mode {
            Mode::Interval => {
                SetTimer(self.ctl, T_ROTATE, self.cfg.minutes * 60_000, None);
            }
            Mode::Schedule => {
                SetTimer(self.ctl, T_SCHEDULE, 60_000, None);
            }
            Mode::Off => {}
        }
        UnregisterHotKey(self.ctl, HOTKEY_ID);
        if self.cfg.hotkey {
            RegisterHotKey(self.ctl, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'N' as u32);
        }
    }

    unsafe fn check_schedule(&mut self) {
        if let Some(p) = pairs::scheduled(&self.pairs(), now_minutes()).map(|p| p.id.clone()) {
            self.switch(&p);
        }
    }

    unsafe fn reload(&mut self) {
        self.cfg = load_config();
        let mut want = self.cfg.active.clone();
        if self.cfg.mode == Mode::Schedule {
            if let Some(p) = pairs::scheduled(&self.pairs(), now_minutes()) {
                want = p.id.clone();
            }
        }
        if self.lib.get(&want).is_none() {
            want = DEFAULT_ID.into();
        }
        self.switch(&want);
        self.arm_timers();
    }

    unsafe fn next(&mut self, random: bool) {
        if let Some(id) = self.pick_next(random) {
            self.switch(&id);
        }
    }

    // ---- tray ----
    unsafe fn tray_data(&self) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = mem::zeroed();
        nid.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.ctl;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.icon;
        let name = self.lib.get(&self.cur).map(|p| p.name).unwrap_or_default();
        for (d, s) in nid.szTip.iter_mut().zip(wide(&format!("Hover wallpaper: {name}"))) {
            *d = s;
        }
        nid
    }

    unsafe fn add_tray(&self) {
        Shell_NotifyIconW(NIM_ADD, &self.tray_data());
    }

    unsafe fn update_tip(&self) {
        Shell_NotifyIconW(NIM_MODIFY, &self.tray_data());
    }

    unsafe fn menu(&mut self) {
        let m = CreatePopupMenu();
        let pairs = self.pairs();
        for (i, p) in pairs.iter().enumerate() {
            let flags = MF_STRING | if p.id == self.cur { MF_CHECKED } else { 0 };
            AppendMenuW(m, flags, CMD_PAIR + i, wide(&p.name).as_ptr());
        }
        AppendMenuW(m, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(m, MF_STRING, CMD_NEXT, wide("Next pair").as_ptr());
        AppendMenuW(m, MF_STRING, CMD_OPEN, wide("Open settings...").as_ptr());
        AppendMenuW(m, MF_STRING, CMD_EXIT, wide("Exit (returns at next login)").as_ptr());
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(self.ctl); // required so the menu closes when clicking elsewhere
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, self.ctl, ptr::null()) as usize;
        PostMessageW(self.ctl, WM_NULL, 0, 0);
        DestroyMenu(m);
        match cmd {
            0 => {}
            CMD_NEXT => self.next(false),
            CMD_OPEN => {
                let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default()).spawn();
            }
            CMD_EXIT => {
                DestroyWindow(self.ctl);
            }
            c => {
                if let Some(p) = pairs.get(c - CMD_PAIR) {
                    self.switch(&p.id);
                    if self.cfg.mode == Mode::Interval {
                        self.arm_timers(); // restart the countdown after a manual pick
                    }
                }
            }
        }
    }

    // ---- effect ----
    unsafe fn tick(&mut self) {
        let (dc, ctl, fps) = (self.dc, self.ctl, self.cfg.fps);
        let eng = self.eng.as_mut().unwrap();
        if eng.fading() {
            return;
        }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        // Cursor over an app window / taskbar: keep the last desktop position, effect settles and idles.
        let cursor = if on_desktop(p) { Some((p.x as f32, p.y as f32)) } else { None };
        let moving = eng.step(cursor);
        for r in &eng.out {
            eng.present(dc, 0, 0, *r);
        }
        if moving != self.fast {
            self.fast = moving;
            SetTimer(ctl, T_FRAME, if moving { 1000 / fps } else { IDLE_MS }, None);
        }
    }

    unsafe fn fade_tick(&mut self) {
        let (dc, ctl) = (self.dc, self.ctl);
        let eng = self.eng.as_mut().unwrap();
        let more = eng.fade_step();
        for r in &eng.out {
            eng.present(dc, 0, 0, *r);
        }
        if !more {
            KillTimer(ctl, T_FADE);
        }
    }
}

unsafe fn on_desktop(p: POINT) -> bool {
    let hw = WindowFromPoint(p);
    if hw.is_null() {
        return false;
    }
    let root = GetAncestor(hw, GA_ROOT);
    let mut cls = [0u16; 32];
    let len = GetClassNameW(root, cls.as_mut_ptr(), 32) as usize;
    let c = String::from_utf16_lossy(&cls[..len]);
    c == "Progman" || c == "WorkerW"
}

/// Both layers of a pair at screen size, darkened by the pair's setting.
fn load_layers(lib: &Library, id: &str, w: usize, h: usize) -> Option<(Vec<u32>, Vec<u32>)> {
    let dark = lib.get(id)?.dark;
    let g = Gdip::new();
    let layer = |slot: usize| {
        let file = lib.image(id, slot);
        let mut px = if file.exists() { g.load(Src::File(&file), w, h) } else { None };
        if px.is_none() && id == DEFAULT_ID {
            px = g.load(Src::Mem(if slot == 0 { DEFAULT_REST } else { DEFAULT_REVEAL }), w, h);
        }
        px.map(|mut p| {
            darken(&mut p, dark);
            p
        })
    };
    Some((layer(0)?, layer(1)?))
}

unsafe extern "system" fn ctl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if APP.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let a = &mut *APP;
    match msg {
        WM_TIMER => {
            match wp {
                T_FRAME => a.tick(),
                T_FADE => a.fade_tick(),
                T_ROTATE => a.next(false),
                T_SCHEDULE => a.check_schedule(),
                _ => {}
            }
            0
        }
        WM_RELOAD => {
            a.reload();
            0
        }
        WM_NEXT | WM_HOTKEY => {
            a.next(false);
            if a.cfg.mode == Mode::Interval {
                a.arm_timers();
            }
            0
        }
        WM_TRAY => {
            let ev = (lp & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                a.menu();
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &a.tray_data());
            UnregisterHotKey(hwnd, HOTKEY_ID);
            DestroyWindow(a.wp);
            PostQuitMessage(0);
            0
        }
        m if m == a.taskbar_msg && m != 0 => {
            a.add_tray(); // explorer restarted
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn wp_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            if !APP.is_null() {
                if let Some(e) = &(*APP).eng {
                    e.present(dc, 0, 0, [0, 0, e.w, e.h]);
                }
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_DISPLAYCHANGE => {
            // Windows also sends this at startup; quit only on a real resolution change (relaunch to resize).
            let (nw, nh) = ((lp & 0xFFFF) as i32, ((lp >> 16) & 0xFFFF) as i32);
            if !APP.is_null() && ((*APP).w != nw || (*APP).h != nh) {
                PostMessageW((*APP).ctl, WM_CLOSE, 0, 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn find_worker(top: HWND, lp: LPARAM) -> BOOL {
    if !FindWindowExW(top, ptr::null_mut(), wide("SHELLDLL_DefView").as_ptr(), ptr::null()).is_null() {
        *(lp as *mut HWND) = FindWindowExW(ptr::null_mut(), top, wide("WorkerW").as_ptr(), ptr::null());
    }
    1
}

/// Returns (parent, insert-after) for a window behind the desktop icons.
/// Legacy shell: bottom of the extra top-level WorkerW. 24H2+: child of Progman, just under SHELLDLL_DefView.
unsafe fn wallpaper_parent() -> (HWND, HWND) {
    let progman = FindWindowW(wide("Progman").as_ptr(), ptr::null());
    let mut res = 0usize;
    SendMessageTimeoutW(progman, 0x052C, 0xD, 1, SMTO_NORMAL, 1000, &mut res);
    let mut worker: HWND = ptr::null_mut();
    EnumWindows(Some(find_worker), &mut worker as *mut HWND as LPARAM);
    if !worker.is_null() {
        return (worker, HWND_BOTTOM);
    }
    let defview = FindWindowExW(progman, ptr::null_mut(), wide("SHELLDLL_DefView").as_ptr(), ptr::null());
    if !defview.is_null() {
        return (progman, defview);
    }
    (progman, HWND_BOTTOM)
}

unsafe fn find_ctl() -> HWND {
    FindWindowExW(HWND_MESSAGE, ptr::null_mut(), wide(CTL_CLASS).as_ptr(), ptr::null())
}

pub fn is_running() -> bool {
    unsafe { !find_ctl().is_null() }
}

/// Tell a running wallpaper process to re-read its settings and switch pair now.
pub fn send_reload() {
    unsafe { PostMessageW(find_ctl(), WM_RELOAD, 0, 0) };
}

/// Ask a running wallpaper process to exit and wait (up to ~3 s) until it is gone.
pub fn stop() {
    unsafe {
        let w = find_ctl();
        if w.is_null() {
            return;
        }
        PostMessageW(w, WM_CLOSE, 0, 0);
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if find_ctl().is_null() {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(150)); // let the process release its mutex
    }
}

/// 32x32 gold disc with a dark ring, drawn in code so no icon resource is needed.
unsafe fn make_icon() -> HICON {
    let mut px = [0u32; 32 * 32];
    for y in 0..32 {
        for x in 0..32 {
            let d = (((x as f32 - 15.5).powi(2) + (y as f32 - 15.5).powi(2)) as f32).sqrt();
            px[y * 32 + x] = if d < 11.0 { 0xFFF4C430 } else if d < 14.5 { 0xFF1A1A2E } else { 0 };
        }
    }
    let color = CreateBitmap(32, 32, 1, 32, px.as_ptr() as *const _);
    let mask = CreateBitmap(32, 32, 1, 1, ptr::null());
    let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&ii);
    DeleteObject(color);
    DeleteObject(mask);
    icon
}

pub fn run() {
    unsafe {
        let _mtx = CreateMutexW(ptr::null(), 0, wide("Local\\OnePieceWallpaper").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let lib = Library::new(install_dir());
        let mut cfg = load_config();
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1) | 1;

        let hinst = GetModuleHandleW(ptr::null());
        let (wp_cls, ctl_cls) = (wide(WND_CLASS), wide(CTL_CLASS));
        RegisterClassW(&WNDCLASSW { style: CS_OWNDC, lpfnWndProc: Some(wp_proc), hInstance: hinst, lpszClassName: wp_cls.as_ptr(), ..mem::zeroed() });
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(ctl_proc), hInstance: hinst, lpszClassName: ctl_cls.as_ptr(), ..mem::zeroed() });

        let mut app = App {
            ctl: ptr::null_mut(),
            wp: ptr::null_mut(),
            dc: ptr::null_mut(),
            eng: None,
            w,
            h,
            cfg: cfg.clone(),
            lib,
            cur: String::new(),
            fast: false,
            rng: seed,
            icon: make_icon(),
            taskbar_msg: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
        };

        // Which pair first: schedule wins, then the on-start rule, then the saved one.
        let mut first = cfg.active.clone();
        if cfg.mode == Mode::Schedule {
            if let Some(p) = pairs::scheduled(&app.pairs(), now_minutes()) {
                first = p.id.clone();
            }
        } else if cfg.on_start != OnStart::Keep {
            app.cur = first.clone();
            if let Some(id) = app.pick_next(cfg.on_start == OnStart::Random) {
                first = id;
            }
        }
        if app.lib.get(&first).is_none() {
            first = DEFAULT_ID.into();
        }
        let layers = load_layers(&app.lib, &first, w as usize, h as usize).or_else(|| {
            first = DEFAULT_ID.into();
            load_layers(&app.lib, DEFAULT_ID, w as usize, h as usize)
        });
        let Some((rest, reveal)) = layers else { return };
        app.cur = first.clone();
        cfg.active = first;
        let _ = save_config(&cfg);
        app.cfg = cfg;

        let wp = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, wp_cls.as_ptr(), wide("One Piece Wallpaper").as_ptr(), WS_POPUP, 0, 0, w, h, ptr::null_mut(), ptr::null_mut(), hinst, ptr::null());
        let ctl = CreateWindowExW(0, ctl_cls.as_ptr(), wide("Hover wallpaper control").as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, ptr::null_mut(), hinst, ptr::null());
        if wp.is_null() || ctl.is_null() {
            return;
        }
        let dc = GetDC(wp);
        let head_r = (w.min(h) as f32 * 0.24).max(130.0);
        let Some(eng) = Engine::new(dc, w, h, rest, reveal, app.cfg.fps, head_r) else { return };
        app.eng = Some(eng);
        app.ctl = ctl;
        app.wp = wp;
        app.dc = dc;
        APP = Box::into_raw(Box::new(app));
        let a = &mut *APP;

        // Reparent behind the desktop icons, placed at the primary monitor's origin.
        let (parent, after) = wallpaper_parent();
        SetParent(wp, parent);
        SetWindowLongPtrW(wp, GWL_STYLE, (WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS) as isize);
        // Progman has no redirection bitmap, so plain GDI output never reaches DWM; a layered window does.
        SetWindowLongPtrW(wp, GWL_EXSTYLE, (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED) as isize);
        SetLayeredWindowAttributes(wp, 0, 255, LWA_ALPHA);
        let mut o = POINT { x: 0, y: 0 };
        ScreenToClient(parent, &mut o);
        SetWindowPos(wp, after, o.x, o.y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED);

        a.add_tray();
        a.arm_timers();
        SetTimer(ctl, T_FRAME, IDLE_MS, None);

        let mut msg: MSG = mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
