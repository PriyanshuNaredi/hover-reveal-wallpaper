// Saved pairs: named folders `pairs/<id>/{rest.img, reveal.img, pair.ini}` under the install dir.
// The built-in "default" pair has no image files (it uses the embedded images) and only an optional pair.ini.
use crate::common::{DEFAULT_REST, DEFAULT_REVEAL};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const DEFAULT_ID: &str = "default";
const MAGIC: &[u8; 4] = b"HWP1";
const MAX_BLOB: usize = 256 << 20; // per image inside a .hwpair

#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub id: String,
    pub name: String,
    pub dark: u32, // 0..=60
    pub rotate: bool,
    pub from: Option<u32>, // minutes since midnight; schedule window [from, to)
    pub to: Option<u32>,
}

impl Pair {
    pub fn new(id: &str, name: &str) -> Pair {
        Pair { id: id.into(), name: name.into(), dark: 30, rotate: true, from: None, to: None }
    }
}

pub struct Library {
    pub root: PathBuf,
}

/// Lower-case file-system-safe id from a display name.
pub fn sanitize(name: &str) -> String {
    let mut s: String = name.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).collect();
    s = s.trim_matches('-').chars().take(40).collect();
    if s.is_empty() { "pair".into() } else { s }
}

pub fn parse_hm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

pub fn fmt_hm(m: u32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Is `now` inside [from, to)? Windows may wrap past midnight; from == to is empty.
pub fn in_window(now: u32, from: u32, to: u32) -> bool {
    if from < to { now >= from && now < to } else if from > to { now >= from || now < to } else { false }
}

pub fn scheduled(pairs: &[Pair], now: u32) -> Option<&Pair> {
    pairs.iter().find(|p| matches!((p.from, p.to), (Some(f), Some(t)) if in_window(now, f, t)))
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(60).collect()
}

impl Library {
    pub fn new(root: PathBuf) -> Library {
        Library { root }
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join("pairs").join(id)
    }

    pub fn image(&self, id: &str, slot: usize) -> PathBuf {
        self.dir(id).join(if slot == 0 { "rest.img" } else { "reveal.img" })
    }

    /// Image bytes of a pair slot; the default pair falls back to the embedded images.
    pub fn image_bytes(&self, id: &str, slot: usize) -> io::Result<Vec<u8>> {
        match fs::read(self.image(id, slot)) {
            Ok(b) => Ok(b),
            Err(_) if id == DEFAULT_ID => Ok((if slot == 0 { DEFAULT_REST } else { DEFAULT_REVEAL }).to_vec()),
            Err(e) => Err(e),
        }
    }

    pub fn get(&self, id: &str) -> Option<Pair> {
        let text = fs::read_to_string(self.dir(id).join("pair.ini")).ok();
        if text.is_none() && id != DEFAULT_ID {
            return None;
        }
        let mut p = Pair::new(id, if id == DEFAULT_ID { "Default" } else { id });
        for line in text.unwrap_or_default().lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "name" if id != DEFAULT_ID && !clean(v).is_empty() => p.name = clean(v),
                "dark" => p.dark = v.parse().unwrap_or(30).min(60),
                "rotate" => p.rotate = v != "0",
                "from" => p.from = parse_hm(v),
                "to" => p.to = parse_hm(v),
                _ => {}
            }
        }
        Some(p)
    }

    pub fn save(&self, p: &Pair) -> io::Result<()> {
        fs::create_dir_all(self.dir(&p.id))?;
        let hm = |o: Option<u32>| o.map(fmt_hm).unwrap_or_default();
        let text = format!("name={}\ndark={}\nrotate={}\nfrom={}\nto={}\n", clean(&p.name), p.dark.min(60), p.rotate as u8, hm(p.from), hm(p.to));
        fs::write(self.dir(&p.id).join("pair.ini"), text)
    }

    /// Default first, then saved pairs by name.
    pub fn list(&self) -> Vec<Pair> {
        let mut v: Vec<Pair> = fs::read_dir(self.root.join("pairs"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|id| id != DEFAULT_ID)
            .filter_map(|id| self.get(&id))
            .collect();
        v.sort_by_key(|p| p.name.to_lowercase());
        v.insert(0, self.get(DEFAULT_ID).unwrap());
        v
    }

    pub fn find_by_name(&self, name: &str) -> Option<Pair> {
        self.list().into_iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn unique_id(&self, name: &str) -> String {
        let base = sanitize(name);
        let base = if base == DEFAULT_ID { "default-2".to_string() } else { base };
        let mut id = base.clone();
        let mut n = 2;
        while self.dir(&id).exists() {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    pub fn delete(&self, id: &str) -> io::Result<()> {
        if id == DEFAULT_ID {
            return fs::remove_file(self.dir(id).join("pair.ini")).or(Ok(()));
        }
        fs::remove_dir_all(self.dir(id))
    }

    /// Write one pair into a single `.hwpair` file (images are stored as they are).
    pub fn export(&self, id: &str, dest: &Path) -> io::Result<()> {
        let p = self.get(id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such pair"))?;
        let (a, b) = (self.image_bytes(id, 0)?, self.image_bytes(id, 1)?);
        let name = clean(&p.name);
        let mut out = Vec::with_capacity(a.len() + b.len() + 64);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(p.dark as u8);
        out.push(p.rotate as u8);
        for blob in [&a, &b] {
            out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
            out.extend_from_slice(blob);
        }
        fs::write(dest, out)
    }

    /// Read a `.hwpair` file into a new pair (name made unique). Rejects malformed or oversized files.
    pub fn import(&self, src: &Path) -> io::Result<Pair> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        if fs::metadata(src)?.len() as usize > 2 * MAX_BLOB + 1024 {
            return Err(bad("file too large"));
        }
        let data = fs::read(src)?;
        let mut pos = 0usize;
        let mut take = |n: usize| -> io::Result<&[u8]> {
            let end = pos.checked_add(n).filter(|&e| e <= data.len()).ok_or_else(|| bad("truncated file"))?;
            let s = &data[pos..end];
            pos = end;
            Ok(s)
        };
        if take(4)? != MAGIC {
            return Err(bad("not a pair file"));
        }
        let nl = u32::from_le_bytes(take(4)?.try_into().unwrap()) as usize;
        if nl > 200 {
            return Err(bad("bad name"));
        }
        let name = clean(&String::from_utf8_lossy(take(nl)?));
        let (dark, rotate) = (take(1)?[0].min(60) as u32, take(1)?[0] != 0);
        let mut blobs = Vec::new();
        for _ in 0..2 {
            let n = u32::from_le_bytes(take(4)?.try_into().unwrap()) as usize;
            if n == 0 || n > MAX_BLOB {
                return Err(bad("bad image size"));
            }
            blobs.push(take(n)?.to_vec());
        }
        let mut name = if name.is_empty() { "Imported".to_string() } else { name };
        let mut k = 2;
        let base = name.clone();
        while self.find_by_name(&name).is_some() {
            name = format!("{base} ({k})");
            k += 1;
        }
        let id = self.unique_id(&name);
        fs::create_dir_all(self.dir(&id))?;
        fs::write(self.image(&id, 0), &blobs[0])?;
        fs::write(self.image(&id, 1), &blobs[1])?;
        let p = Pair { id, name, dark, rotate, from: None, to: None };
        self.save(&p)?;
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> Library {
        let d = std::env::temp_dir().join(format!("hwp-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Library::new(d)
    }

    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize("  My Pair!! "), "my-pair");
        assert_eq!(sanitize("../../x"), "x");
        assert_eq!(sanitize("???"), "pair");
        assert!(sanitize(&"a".repeat(100)).len() <= 40);
    }

    #[test]
    fn time_windows() {
        let (h6, h18) = (6 * 60, 18 * 60);
        assert!(in_window(12 * 60, h6, h18));
        assert!(!in_window(h18, h6, h18)); // end is exclusive
        assert!(in_window(23 * 60, h18, h6)); // wraps midnight
        assert!(in_window(2 * 60, h18, h6));
        assert!(!in_window(12 * 60, h18, h6));
        assert!(!in_window(100, 100, 100));
        assert_eq!(parse_hm("06:05"), Some(365));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("6"), None);
        assert_eq!(fmt_hm(365), "06:05");
    }

    #[test]
    fn schedule_picks_first_match() {
        let mut day = Pair::new("day", "Day");
        (day.from, day.to) = (Some(360), Some(1080));
        let mut night = Pair::new("night", "Night");
        (night.from, night.to) = (Some(1080), Some(360));
        let v = vec![Pair::new("default", "Default"), day, night];
        assert_eq!(scheduled(&v, 600).unwrap().id, "day");
        assert_eq!(scheduled(&v, 1200).unwrap().id, "night");
        assert!(scheduled(&v[..1], 600).is_none());
    }

    #[test]
    fn save_list_delete_and_unique_ids() {
        let l = tmp("lib");
        assert_eq!(l.list().len(), 1); // just Default
        let id = l.unique_id("Sunset");
        let mut p = Pair::new(&id, "Sunset");
        p.dark = 45;
        l.save(&p).unwrap();
        assert_eq!(l.unique_id("sunset"), "sunset-2");
        assert_eq!(l.unique_id("Default"), "default-2");
        let names: Vec<_> = l.list().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Default", "Sunset"]);
        assert_eq!(l.get(&id).unwrap().dark, 45);
        assert_eq!(l.find_by_name("SUNSET").unwrap().id, id);
        l.delete(&id).unwrap();
        assert!(l.get(&id).is_none());
        let _ = fs::remove_dir_all(&l.root);
    }

    #[test]
    fn export_import_roundtrip_and_rejects_garbage() {
        let l = tmp("io");
        let id = l.unique_id("Pic");
        fs::create_dir_all(l.dir(&id)).unwrap();
        fs::write(l.image(&id, 0), b"AAAA").unwrap();
        fs::write(l.image(&id, 1), b"BBBBBB").unwrap();
        let mut p = Pair::new(&id, "Pic");
        p.dark = 12;
        p.rotate = false;
        l.save(&p).unwrap();
        let file = l.root.join("p.hwpair");
        l.export(&id, &file).unwrap();
        let q = l.import(&file).unwrap(); // same name exists -> renamed
        assert_eq!(q.name, "Pic (2)");
        assert_eq!((q.dark, q.rotate), (12, false));
        assert_eq!(fs::read(l.image(&q.id, 1)).unwrap(), b"BBBBBB");
        // garbage and truncated input must fail cleanly
        fs::write(&file, b"nope").unwrap();
        assert!(l.import(&file).is_err());
        let mut cut = fs::read(l.root.join("p.hwpair")).unwrap();
        cut.truncate(cut.len() - 3);
        fs::write(&file, cut).unwrap();
        assert!(l.import(&file).is_err());
        let _ = fs::remove_dir_all(&l.root);
    }

    #[test]
    fn default_pair_exports_embedded_images() {
        let l = tmp("def");
        let file = l.root.join("d.hwpair");
        fs::create_dir_all(&l.root).unwrap();
        l.export(DEFAULT_ID, &file).unwrap();
        let q = l.import(&file).unwrap();
        assert_eq!(fs::read(l.image(&q.id, 0)).unwrap(), DEFAULT_REST);
        let _ = fs::remove_dir_all(&l.root);
    }
}
