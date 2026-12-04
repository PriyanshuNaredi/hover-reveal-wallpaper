// Headless wallpaper process (`--run`): a window behind the desktop icons driven by the engine.
use crate::{
    common::*,
    engine::Engine,
    gdip::{darken, Gdip, Src},
};
use std::{mem, ptr};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::WindowsAndMessaging::*,
};

const TIMER: usize = 1;
const IDLE_MS: u32 = 200;

struct App {
    hwnd: HWND,
    dc: HDC,
    eng: Engine,
    fps: u32,
    fast: bool,
}

static mut APP: *mut App = ptr::null_mut();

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

unsafe fn tick(a: &mut App) {
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    // Cursor over an app window / taskbar: keep the last desktop position, effect settles and idles.
    let cursor = if on_desktop(p) { Some((p.x as f32, p.y as f32)) } else { None };
    let moving = a.eng.step(cursor);
    for r in &a.eng.out {
        a.eng.present(a.dc, 0, 0, *r);
    }
    if moving != a.fast {
        a.fast = moving;
        SetTimer(a.hwnd, TIMER, if moving { 1000 / a.fps } else { IDLE_MS }, None);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            if !APP.is_null() {
                tick(&mut *APP);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            if !APP.is_null() {
                let a = &*APP;
                a.eng.present(dc, 0, 0, [0, 0, a.eng.w, a.eng.h]);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_DISPLAYCHANGE => {
            // Windows also sends this at startup; quit only on a real resolution change (relaunch to resize).
            let (nw, nh) = ((lp & 0xFFFF) as i32, ((lp >> 16) & 0xFFFF) as i32);
            if !APP.is_null() && ((*APP).eng.w != nw || (*APP).eng.h != nh) {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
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

unsafe fn find_window() -> HWND {
    FindWindowExW(wallpaper_parent().0, ptr::null_mut(), wide(WND_CLASS).as_ptr(), ptr::null())
}

pub fn is_running() -> bool {
    unsafe { !find_window().is_null() }
}

/// Ask a running wallpaper process to exit and wait (up to ~3 s) until its window is gone.
pub fn stop() {
    unsafe {
        let w = find_window();
        if w.is_null() {
            return;
        }
        PostMessageW(w, WM_CLOSE, 0, 0);
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if find_window().is_null() {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100)); // let the process release its mutex
    }
}

pub fn run() {
    unsafe {
        let _mtx = CreateMutexW(ptr::null(), 0, wide("Local\\OnePieceWallpaper").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let cfg = load_config();
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (rest, reveal) = {
            let g = Gdip::new();
            let layer = |slot: usize, default: &[u8]| {
                let custom = custom_image(slot);
                let mut px = if custom.exists() { g.load(Src::File(&custom), w as usize, h as usize) } else { None };
                if px.is_none() {
                    px = g.load(Src::Mem(default), w as usize, h as usize);
                }
                px.map(|mut p| {
                    darken(&mut p, cfg.dark);
                    p
                })
            };
            match (layer(0, DEFAULT_REST), layer(1, DEFAULT_REVEAL)) {
                (Some(a), Some(b)) => (a, b),
                _ => return,
            }
        };

        let cls = wide(WND_CLASS);
        let hinst = GetModuleHandleW(ptr::null());
        let wc = WNDCLASSW { style: CS_OWNDC, lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: cls.as_ptr(), ..mem::zeroed() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            cls.as_ptr(),
            wide("One Piece Wallpaper").as_ptr(),
            WS_POPUP,
            0,
            0,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        let dc = GetDC(hwnd);
        let head_r = (w.min(h) as f32 * 0.24).max(130.0);
        let Some(eng) = Engine::new(dc, w, h, rest, reveal, cfg.fps, head_r) else { return };
        APP = Box::into_raw(Box::new(App { hwnd, dc, eng, fps: cfg.fps, fast: false }));

        // Reparent behind the desktop icons, placed at the primary monitor's origin.
        let (parent, after) = wallpaper_parent();
        SetParent(hwnd, parent);
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS) as isize);
        // Progman has no redirection bitmap, so plain GDI output never reaches DWM; a layered window does.
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED) as isize);
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        let mut o = POINT { x: 0, y: 0 };
        ScreenToClient(parent, &mut o);
        SetWindowPos(hwnd, after, o.x, o.y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED);
        SetTimer(hwnd, TIMER, IDLE_MS, None);

        let mut msg: MSG = mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
