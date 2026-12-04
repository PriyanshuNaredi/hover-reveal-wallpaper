// Comet-trail reveal engine. Software renderer: each frame touches only the pixels the trail changed.
// Shared by the wallpaper window and the preview in the app.
use std::{collections::VecDeque, mem, ptr, time::Instant};
use windows_sys::Win32::Graphics::Gdi::*;

const LERP_60: f32 = 0.13; // cursor smoothing per frame at 60 Hz (same as the web demo)
const EMPTY: (i32, i32) = (i32::MAX, i32::MIN);
const BAND: i32 = 32; // rows per present call

struct Fade {
    rest: Vec<u32>,
    reveal: Vec<u32>,
    left: u32, // frames remaining, including the current one
}

pub struct Engine {
    pub w: i32,
    pub h: i32,
    mem: HDC,
    bmp: HBITMAP,
    bits: *mut u32,
    rest: Vec<u32>,
    reveal: Vec<u32>,
    mw: usize, // half-resolution mask
    mh: usize,
    mask: Vec<u8>,
    vm: Vec<u8>,
    ext: Vec<(i32, i32)>,   // per half-res row: x span written this frame
    pext: Vec<(i32, i32)>,  // ... and last frame
    pgl: ((f32, f32), f32), // last frame's glow disc
    bmin: Vec<i32>,
    bmax: Vec<i32>,
    glow: Vec<[u32; 4]>, // [alpha 0..256, premultiplied r, g, b] indexed by dist^2 / R^2
    fps: u32,
    n: usize, // trail length
    r: f32,   // head radius
    trail: VecDeque<(f32, f32)>,
    smooth: (f32, f32),
    target: (f32, f32),
    have: bool,
    dirty: [i32; 4],
    last: Instant,
    settled: bool,
    full: bool, // next render rewrites every pixel
    fade: Option<Fade>,
    /// Rects (x, y, w, h) changed by the last `step`; present them with `present`.
    pub out: Vec<[i32; 4]>,
}

impl Engine {
    /// `layers` are w*h 0x00RRGGBB buffers: `rest` shown everywhere, `reveal` inside the trail.
    pub unsafe fn new(dc: HDC, w: i32, h: i32, rest: Vec<u32>, reveal: Vec<u32>, fps: u32, head_r: f32) -> Option<Engine> {
        let mem = CreateCompatibleDC(dc);
        let mut bi: BITMAPINFO = mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..mem::zeroed()
        };
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() {
            return None;
        }
        SelectObject(mem, bmp);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let glow = (0..1024)
            .map(|i| {
                let s = (i as f32 / 1023.0).sqrt();
                let (c0, c1, a0, a1, t) = if s <= 0.45 {
                    ([255.0, 245.0, 215.0], [244.0, 196.0, 48.0], 0.30, 0.14, s / 0.45)
                } else {
                    ([244.0, 196.0, 48.0], [0.0; 3], 0.14, 0.0, (s - 0.45) / 0.55)
                };
                let al = lerp(a0, a1, t);
                let pm = |k: usize| (lerp(c0[k], c1[k], t) * al).round() as u32;
                [(al * 256.0).round() as u32, pm(0), pm(1), pm(2)]
            })
            .collect();
        let (mw, mh) = (((w + 1) / 2) as usize, ((h + 1) / 2) as usize);
        let n = fps as usize; // ~1 s of history, like 60 points at 60 Hz
        let mut e = Engine {
            w,
            h,
            mem,
            bmp,
            bits: bits as *mut u32,
            rest,
            reveal,
            mw,
            mh,
            mask: vec![0; mw * mh],
            vm: vec![0; mw],
            ext: vec![EMPTY; mh],
            pext: vec![EMPTY; mh],
            pgl: ((0.0, 0.0), 0.0),
            bmin: vec![0; (h / BAND + 1) as usize],
            bmax: vec![0; (h / BAND + 1) as usize],
            glow,
            fps,
            n,
            r: head_r,
            trail: VecDeque::with_capacity(n + 1),
            smooth: (0.0, 0.0),
            target: (0.0, 0.0),
            have: false,
            dirty: [0; 4],
            last: Instant::now(),
            settled: true,
            full: false,
            fade: None,
            out: Vec::with_capacity(8),
        };
        e.reset();
        Some(e)
    }

    /// Swap in new layers (same size) and restart the trail.
    pub unsafe fn set_layers(&mut self, rest: Vec<u32>, reveal: Vec<u32>) {
        self.rest = rest;
        self.reveal = reveal;
        self.reset();
    }

    unsafe fn reset(&mut self) {
        ptr::copy_nonoverlapping(self.rest.as_ptr(), self.bits, self.rest.len());
        self.mask.fill(0);
        self.ext.fill(EMPTY);
        self.pext.fill(EMPTY);
        self.pgl = ((0.0, 0.0), 0.0);
        self.trail.clear();
        self.have = false;
        self.settled = true;
        self.dirty = [0; 4];
        self.fade = None;
    }

    /// Start a linear crossfade to new layers over `frames` calls of `fade_step` (same size buffers).
    pub fn begin_fade(&mut self, rest: Vec<u32>, reveal: Vec<u32>, frames: u32) {
        self.fade = Some(Fade { rest, reveal, left: frames.max(2) });
    }

    pub fn fading(&self) -> bool {
        self.fade.is_some()
    }

    /// One crossfade frame; fills `out` with the rects to present. Returns true while more frames remain.
    pub unsafe fn fade_step(&mut self) -> bool {
        self.out.clear();
        let Some(f) = self.fade.as_mut() else { return false };
        if f.left <= 1 {
            let f = self.fade.take().unwrap();
            self.rest = f.rest;
            self.reveal = f.reveal;
        } else {
            // each step moves 1/left of the remaining distance, which ends exactly on the target
            let m = 255 / f.left;
            for (d, s) in self.rest.iter_mut().zip(&f.rest) {
                *d = mix(*d, *s, m);
            }
            for (d, s) in self.reveal.iter_mut().zip(&f.reveal) {
                *d = mix(*d, *s, m);
            }
            f.left -= 1;
        }
        if self.trail.is_empty() {
            ptr::copy_nonoverlapping(self.rest.as_ptr(), self.bits, self.rest.len());
            self.out.push([0, 0, self.w, self.h]);
        } else {
            self.full = true;
            self.render();
        }
        self.fade.is_some()
    }

    pub unsafe fn present(&self, dst: HDC, ox: i32, oy: i32, r: [i32; 4]) {
        BitBlt(dst, ox + r[0], oy + r[1], r[2], r[3], self.mem, r[0], r[1], SRCCOPY);
    }

    /// Advance one frame. `cursor` = new target in engine pixels, or None to keep the last one.
    /// Returns true while the trail is still moving (caller should keep ticking fast).
    pub unsafe fn step(&mut self, cursor: Option<(f32, f32)>) -> bool {
        self.out.clear();
        if let Some(t) = cursor {
            self.target = t;
            if !self.have {
                self.have = true;
                self.smooth = t;
            }
        }
        if !self.have {
            return false;
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(2.0 / self.fps as f32);
        self.last = now;
        let k = 1.0 - (1.0 - LERP_60).powf(dt * 60.0);
        self.smooth.0 += (self.target.0 - self.smooth.0) * k;
        self.smooth.1 += (self.target.1 - self.smooth.1) * k;
        self.trail.push_front(self.smooth);
        self.trail.truncate(self.n);

        let s = self.smooth;
        let far = |t: &(f32, f32)| (t.0 - s.0).abs() > 0.05 || (t.1 - s.1).abs() > 0.05;
        let moving = self.trail.iter().any(far) || far(&self.target);
        if moving {
            self.settled = false;
            self.render();
        } else if !self.settled {
            self.settled = true;
            self.render();
        }
        moving
    }

    unsafe fn render(&mut self) {
        let n = self.trail.len();
        if n == 0 {
            return;
        }
        let (w, h) = (self.w, self.h);
        let head = self.trail[0];
        let gr = self.r * 1.45;

        // Row range touched this frame and last (bounding box only limits the rows scanned).
        let mut b = [head.0 - gr, head.1 - gr, head.0 + gr, head.1 + gr];
        for (i, p) in self.trail.iter().enumerate() {
            let r = circle_r(self.r, i, n);
            b[0] = b[0].min(p.0 - r);
            b[1] = b[1].min(p.1 - r);
            b[2] = b[2].max(p.0 + r);
            b[3] = b[3].max(p.1 + r);
        }
        let nb = [
            (b[0].floor() as i32).clamp(0, w),
            ((b[1].floor() as i32) - 2).clamp(0, h), // mask row r also feeds pixel rows 2r-1..2r+2
            (b[2].ceil() as i32).clamp(0, w),
            ((b[3].ceil() as i32) + 2).clamp(0, h),
        ];
        let full = mem::take(&mut self.full);
        let o = self.dirty;
        let (y_lo, y_hi) = if full {
            (0, h)
        } else if o[3] > o[1] {
            (nb[1].min(o[1]), nb[3].max(o[3]))
        } else {
            (nb[1], nb[3])
        };
        self.dirty = nb;
        if y_hi <= y_lo {
            return;
        }

        // Half-res mask: zero last frame's spans, then accumulate every circle's alpha.
        let (mw, mh) = (self.mw, self.mh);
        for y in 0..mh {
            let (x0, x1) = self.pext[y];
            if x0 <= x1 {
                self.mask[y * mw + x0 as usize..=y * mw + x1 as usize].fill(0);
            }
            self.ext[y] = EMPTY;
        }
        for (i, p) in self.trail.iter().enumerate() {
            let t = 1.0 - i as f32 / n as f32;
            let al = (t.powf(1.5) * 256.0).round() as u32;
            draw_circle(&mut self.mask, &mut self.ext, mw, mh, p.0 * 0.5, p.1 * 0.5, circle_r(self.r, i, n) * 0.5, al);
        }

        // Composite only each row's changed span: rest layer, reveal layer through the mask, then glow.
        let g2 = gr * gr;
        let inv = 1023.0 / g2;
        let (b0, b1) = ((y_lo / BAND) as usize, ((y_hi - 1) / BAND) as usize);
        for k in b0..=b1 {
            self.bmin[k] = i32::MAX;
            self.bmax[k] = i32::MIN;
        }
        for y in y_lo..y_hi {
            let j = (y >> 1) as usize;
            let jn = (if y & 1 == 0 { j as i32 - 1 } else { j as i32 + 1 }).clamp(0, mh as i32 - 1) as usize;
            let (mut hx0, mut hx1) = EMPTY;
            for e in [self.ext[j], self.ext[jn], self.pext[j], self.pext[jn]] {
                if e.0 <= e.1 {
                    hx0 = hx0.min(e.0);
                    hx1 = hx1.max(e.1);
                }
            }
            let (mut x0, mut x1) = if hx0 <= hx1 { ((2 * hx0 - 2).max(0), (2 * hx1 + 4).min(w)) } else { EMPTY };
            let gnew = disc_span(head, gr, y, w);
            for g in [gnew, disc_span(self.pgl.0, self.pgl.1, y, w)].into_iter().flatten() {
                x0 = x0.min(g.0);
                x1 = x1.max(g.1);
            }
            if full {
                (x0, x1) = (0, w);
            }
            if x0 >= x1 {
                continue;
            }
            let k = (y / BAND) as usize;
            self.bmin[k] = self.bmin[k].min(x0);
            self.bmax[k] = self.bmax[k].max(x1);

            for i in ((x0 >> 1) - 1).max(0) as usize..(((x1 >> 1) + 1) as usize).min(mw) {
                self.vm[i] = ((3 * self.mask[j * mw + i] as u32 + self.mask[jn * mw + i] as u32) >> 2) as u8;
            }
            let ro = y as usize * w as usize;
            let dst = std::slice::from_raw_parts_mut(self.bits.add(ro), w as usize);
            for x in x0..x1 {
                let xi = x as usize;
                let i = xi >> 1;
                let inn = (if x & 1 == 0 { i as i32 - 1 } else { i as i32 + 1 }).clamp(0, mw as i32 - 1) as usize;
                let m = (3 * self.vm[i] as u32 + self.vm[inn] as u32) >> 2;
                dst[xi] = if m == 0 { self.rest[ro + xi] } else { mix(self.rest[ro + xi], self.reveal[ro + xi], m) };
            }
            if let Some((gx0, gx1)) = gnew {
                let dy = y as f32 + 0.5 - head.1;
                for x in gx0..gx1 {
                    let ddx = x as f32 + 0.5 - head.0;
                    let idx = (((ddx * ddx + dy * dy) * inv) as usize).min(1023);
                    let [ga, pr, pg, pb] = self.glow[idx];
                    let d = dst[x as usize];
                    let ia = 256 - ga;
                    let r = (pr + (((d >> 16) & 255) * ia >> 8)).min(255);
                    let g = (pg + (((d >> 8) & 255) * ia >> 8)).min(255);
                    let bl = (pb + ((d & 255) * ia >> 8)).min(255);
                    dst[x as usize] = (r << 16) | (g << 8) | bl;
                }
            }
        }
        mem::swap(&mut self.ext, &mut self.pext);
        self.pgl = (head, gr);
        for k in b0..=b1 {
            if self.bmin[k] < self.bmax[k] {
                let y = k as i32 * BAND;
                self.out.push([self.bmin[k], y, self.bmax[k] - self.bmin[k], BAND.min(h - y)]);
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.mem);
            DeleteObject(self.bmp);
        }
    }
}

#[inline(always)]
fn mix(b: u32, t: u32, m: u32) -> u32 {
    let im = 255 - m;
    let rb = (t & 0x00FF00FF) * m + (b & 0x00FF00FF) * im + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00FF00FF)) >> 8) & 0x00FF00FF;
    let g = ((t >> 8) & 255) * m + ((b >> 8) & 255) * im + 128;
    let g = ((g + (g >> 8)) >> 8) & 255;
    rb | (g << 8)
}

fn circle_r(head: f32, i: usize, n: usize) -> f32 {
    head * (0.25 + 0.75 * (1.0 - i as f32 / n as f32))
}

fn draw_circle(mask: &mut [u8], ext: &mut [(i32, i32)], mw: usize, mh: usize, cx: f32, cy: f32, r: f32, a: u32) {
    if a == 0 {
        return;
    }
    let y0 = ((cy - r).floor() as i32).max(0);
    let y1 = ((cy + r).ceil() as i32).min(mh as i32 - 1);
    for y in y0..=y1 {
        let dy = y as f32 + 0.5 - cy;
        let q = r * r - dy * dy;
        if q <= 0.0 {
            continue;
        }
        let dx = q.sqrt();
        let x0 = ((cx - dx - 0.5).ceil() as i32).max(0);
        let x1 = ((cx + dx - 0.5).floor() as i32).min(mw as i32 - 1);
        if x0 > x1 {
            continue;
        }
        let e = &mut ext[y as usize];
        *e = (e.0.min(x0), e.1.max(x1));
        let row = &mut mask[y as usize * mw + x0 as usize..=y as usize * mw + x1 as usize];
        for m in row {
            *m = 255 - (((255 - *m as u32) * (256 - a)) >> 8) as u8;
        }
    }
}

/// Horizontal span [start, end) of the disc (c, r) on row y, if any.
fn disc_span(c: (f32, f32), r: f32, y: i32, w: i32) -> Option<(i32, i32)> {
    let dy = y as f32 + 0.5 - c.1;
    let q = r * r - dy * dy;
    if q <= 0.0 {
        return None;
    }
    let dx = q.sqrt();
    Some((((c.0 - dx).floor() as i32).max(0), ((c.0 + dx).ceil() as i32).min(w)))
}
