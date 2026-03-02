//! Which physical drive is a folder on?
//!
//! Two partitions on one drive fail together, so copies only count as separate when they
//! are known to be on different hardware. Whenever that cannot be established (network
//! shares, RAID sets, virtual disks with an unknown backing file) the drive's identity is
//! `known = false`, and copies there never count as separate.
use crate::error::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriveKind {
    Internal,
    External,
    Network,
    Unknown,
}
impl DriveKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::External => "external",
            Self::Network => "network",
            Self::Unknown => "unknown",
        }
    }
}

/// One mounted volume, as the operating system reports it right now.
#[derive(Debug, Clone)]
pub struct Volume {
    /// Stable across renames, drive letters, and reconnects.
    pub id: String,
    pub mount: PathBuf,
    pub label: String,
    pub fs: String,
    pub kind: DriveKind,
    /// Groups volumes on the same hardware right now (for example `disk6`). Not stable.
    pub device: Option<String>,
    /// Stable hardware identity (vendor, product, serial) when the drive reports one.
    pub hw_key: Option<String>,
    pub drive_name: String,
    pub total: i64,
    pub free: i64,
    pub case_sensitive: bool,
}

pub trait DriveProbe: Send + Sync {
    fn volumes(&self) -> Vec<Volume>;
    /// Cheap value that changes when drives are connected, removed, or renamed.
    fn fingerprint(&self) -> String;
    /// Is `root` still on the volume `id`? Must be cheap; called whenever a read fails.
    fn is_present(&self, id: &str, mount: &Path, root: &Path) -> bool;
    /// The mount point holding `path`.
    fn mount_of(&self, path: &Path) -> Option<PathBuf>;
    fn free_space(&self, path: &Path) -> Option<i64>;

    fn volume_of(&self, path: &Path) -> Option<Volume> {
        let m = self.mount_of(path)?;
        self.volumes().into_iter().find(|v| v.mount == m)
    }
}

/// Records what is mounted. Volumes seen together on one device are tied to one drive.
pub fn register(db: &Connection, vols: &[Volume], now: i64) -> Result<()> {
    let mut groups: HashMap<String, Vec<&Volume>> = HashMap::new();
    for v in vols {
        groups.entry(v.device.clone().unwrap_or_else(|| format!("alone:{}", v.id))).or_default().push(v);
    }
    db.execute("UPDATE volumes SET connected=0 WHERE connected=1", [])?;
    for vs in groups.values() {
        let first = vs[0];
        let known = first.device.is_some();
        let mut drive: Option<i64> = None;
        if let Some(k) = &first.hw_key {
            drive = db.query_row("SELECT id FROM drives WHERE hw_key=?", [k], |r| r.get(0)).optional()?;
        }
        let mut prior: Vec<i64> = vec![];
        for v in vs {
            let d: Option<(i64, Option<String>)> =
                db.query_row("SELECT d.id, d.hw_key FROM volumes v JOIN drives d ON d.id=v.drive_id WHERE v.id=?", [&v.id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            if let Some((d, k)) = d {
                // A drive that has reported a different serial number is different hardware.
                if k.is_none() || k == first.hw_key || first.hw_key.is_none() {
                    prior.push(d);
                }
            }
        }
        let drive = match drive.or(prior.first().copied()) {
            Some(d) => d,
            None => {
                db.execute(
                    "INSERT INTO drives(hw_key,name,kind,known,first_seen,last_seen) VALUES(?,?,?,?,?,?)",
                    params![first.hw_key, first.drive_name, first.kind.as_str(), known, now, now],
                )?;
                db.last_insert_rowid()
            }
        };
        db.execute(
            "UPDATE drives SET hw_key=COALESCE(?,hw_key), name=?, kind=?, known=?, last_seen=? WHERE id=?",
            params![first.hw_key, first.drive_name, first.kind.as_str(), known, now, drive],
        )?;
        // Volumes once thought to be on different drives but now seen on one are merged.
        // Erring this way under-counts protection, never over-counts it.
        for p in prior.iter().filter(|p| **p != drive) {
            db.execute("UPDATE volumes SET drive_id=? WHERE drive_id=?", params![drive, p])?;
            db.execute("DELETE FROM drives WHERE id=?", [p])?;
        }
        for v in vs {
            db.execute(
                "INSERT INTO volumes(id,drive_id,label,fs,mount,connected,case_sensitive,total,free,last_seen) VALUES(?,?,?,?,?,1,?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET drive_id=excluded.drive_id,label=excluded.label,fs=excluded.fs,mount=excluded.mount,
                   connected=1,case_sensitive=excluded.case_sensitive,total=excluded.total,free=excluded.free,last_seen=excluded.last_seen",
                params![v.id, drive, v.label, v.fs, v.mount.to_string_lossy(), v.case_sensitive, v.total, v.free, now],
            )?;
        }
    }
    Ok(())
}

/// Serial numbers some enclosures share between units say nothing about identity.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn hw_key(vendor: &str, product: &str, serial: &str) -> Option<String> {
    let s = serial.trim();
    let distinct: std::collections::HashSet<char> = s.chars().collect();
    if s.len() < 6 || distinct.len() < 4 || s.starts_with("0123456789") || s.starts_with("123456789") {
        return None;
    }
    let h = blake3::hash(format!("{}|{}|{s}", vendor.trim(), product.trim()).as_bytes());
    Some(crate::util::hex(&h.as_bytes()[..12]))
}

pub struct OsProbe;

/// Asking the system about every disk takes most of a second, and one click can need the answer
/// several times. It is kept for a moment, and only while the same volumes stay mounted.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn briefly(fingerprint: String, ask: impl FnOnce() -> Vec<Volume>) -> Vec<Volume> {
    static LAST: std::sync::Mutex<Option<(String, std::time::Instant, Vec<Volume>)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if let Some((f, at, v)) = &*last
        && *f == fingerprint
        && at.elapsed().as_secs() < 3
    {
        return v.clone();
    }
    let v = ask();
    *last = Some((fingerprint, std::time::Instant::now(), v.clone()));
    v
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use plist::{Dictionary, Value};
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::process::Command;

    fn run(cmd: &str, args: &[&str]) -> Option<Value> {
        let o = Command::new(cmd).args(args).output().ok()?;
        Value::from_reader(std::io::Cursor::new(o.stdout)).ok()
    }
    fn s(d: &Dictionary, k: &str) -> String {
        d.get(k).and_then(|v| v.as_string()).unwrap_or("").trim().to_string()
    }
    pub fn statfs(p: &Path) -> Option<libc::statfs> {
        let c = CString::new(p.as_os_str().as_bytes()).ok()?;
        // SAFETY: valid C string and a properly sized out-structure.
        unsafe {
            let mut st: libc::statfs = std::mem::zeroed();
            (libc::statfs(c.as_ptr(), &mut st) == 0).then_some(st)
        }
    }
    fn cstr(b: &[libc::c_char]) -> String {
        // SAFETY: the kernel NUL-terminates these fixed-size fields.
        unsafe { CStr::from_ptr(b.as_ptr()) }.to_string_lossy().into_owned()
    }
    /// (mount point, device or remote name, file system)
    pub fn mounts() -> Vec<(String, String, String)> {
        // SAFETY: getfsstat fills at most the given number of bytes.
        let list = unsafe {
            let n = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT).max(0) as usize + 8;
            let mut v: Vec<libc::statfs> = Vec::with_capacity(n);
            let got = libc::getfsstat(v.as_mut_ptr(), (n * size_of::<libc::statfs>()) as i32, libc::MNT_NOWAIT);
            v.set_len(got.max(0) as usize);
            v
        };
        list.iter()
            .map(|m| (cstr(&m.f_mntonname), cstr(&m.f_mntfromname), cstr(&m.f_fstypename)))
            .filter(|(on, _, fs)| {
                !matches!(fs.as_str(), "devfs" | "autofs" | "nullfs" | "lifs")
                    && (!on.starts_with("/System/") || on == "/System/Volumes/Data")
                    && !on.starts_with("/private/var/")
                    && !on.starts_with("/Library/Developer/")
            })
            .collect()
    }

    struct Hw {
        key: Option<String>,
        name: String,
    }
    /// Whole-disk BSD name to the hardware device(s) beneath it. APFS containers appear
    /// under their physical device, so `disk3` resolves to the same device as `disk0`.
    fn hardware() -> (HashMap<String, Vec<usize>>, Vec<Hw>) {
        fn walk(d: &Dictionary, out: &mut Vec<String>) {
            if d.get("Whole").and_then(|v| v.as_boolean()) == Some(true) {
                out.push(s(d, "BSD Name"));
            }
            for c in d.get("IORegistryEntryChildren").and_then(|v| v.as_array()).into_iter().flatten() {
                if let Some(c) = c.as_dictionary() {
                    walk(c, out);
                }
            }
        }
        let mut map: HashMap<String, Vec<usize>> = HashMap::new();
        let mut hws = vec![];
        let tree = run("/usr/sbin/ioreg", &["-a", "-r", "-l", "-c", "IOBlockStorageDevice"]);
        for dev in tree.as_ref().and_then(|t| t.as_array()).into_iter().flatten() {
            let Some(d) = dev.as_dictionary() else { continue };
            let empty = Dictionary::new();
            let c = d.get("Device Characteristics").and_then(|v| v.as_dictionary()).unwrap_or(&empty);
            let (vendor, product) = (s(c, "Vendor Name"), s(c, "Product Name"));
            hws.push(Hw { key: hw_key(&vendor, &product, &s(c, "Serial Number")), name: product });
            let mut disks = vec![];
            walk(d, &mut disks);
            for b in disks {
                map.entry(b).or_default().push(hws.len() - 1);
            }
        }
        (map, hws)
    }
    /// Whole-disk name of an attached disk image to the image file behind it.
    fn images() -> HashMap<String, PathBuf> {
        let mut out = HashMap::new();
        let v = run("/usr/bin/hdiutil", &["info", "-plist"]);
        let imgs = v.as_ref().and_then(|v| v.as_dictionary()).and_then(|d| d.get("images")).and_then(|v| v.as_array());
        for i in imgs.into_iter().flatten().filter_map(|i| i.as_dictionary()) {
            for e in i.get("system-entities").and_then(|v| v.as_array()).into_iter().flatten() {
                if let Some(e) = e.as_dictionary() {
                    out.insert(whole(&s(e, "dev-entry")), PathBuf::from(s(i, "image-path")));
                }
            }
        }
        out
    }
    /// `/dev/disk7s2` to `disk7`.
    fn whole(dev: &str) -> String {
        let n = dev.trim_start_matches("/dev/");
        match n.strip_prefix("disk").and_then(|r| r.find('s').map(|i| i + 4)) {
            Some(i) => n[..i].to_string(),
            None => n.to_string(),
        }
    }

    pub fn volumes() -> Vec<Volume> {
        let mounts = mounts();
        let (hw_of, hws) = hardware();
        let mut imgs: Option<HashMap<String, PathBuf>> = None;
        let mut out = vec![];
        for (on, from, fs) in &mounts {
            // "/" is the sealed system volume; the user's files are on the Data volume.
            if on == "/" && mounts.iter().any(|m| m.0 == "/System/Volumes/Data") {
                continue;
            }
            let mount = PathBuf::from(on);
            let Some(st) = statfs(&mount) else { continue };
            let (total, free) = (st.f_blocks as i64 * st.f_bsize as i64, st.f_bavail as i64 * st.f_bsize as i64);
            let case_sensitive = crate::paths::case_sensitive(&mount);
            if !from.starts_with("/dev/") {
                let name = on.rsplit('/').next().unwrap_or(on).to_string();
                out.push(Volume {
                    id: format!("net:{fs}:{from}"),
                    label: name.clone(),
                    drive_name: format!("{name} (network)"),
                    mount,
                    fs: fs.clone(),
                    kind: DriveKind::Network,
                    device: None,
                    hw_key: None,
                    total,
                    free,
                    case_sensitive,
                });
                continue;
            }
            let info = run("/usr/sbin/diskutil", &["info", "-plist", on]);
            let empty = Dictionary::new();
            let d = info.as_ref().and_then(|v| v.as_dictionary()).unwrap_or(&empty);
            let mut label = s(d, "VolumeName");
            if on == "/System/Volumes/Data" {
                label = label.trim_end_matches(" - Data").to_string();
                if label == "Data" || label.is_empty() {
                    label = "Macintosh HD".into();
                }
            }
            let uuid = s(d, "VolumeUUID");
            let id = if uuid.is_empty() { format!("weak:{fs}:{label}:{total}") } else { uuid };
            // Follow disk images down to the drive that holds the image file.
            let mut disk = whole(from);
            let mut image = false;
            for _ in 0..6 {
                let table = imgs.get_or_insert_with(images);
                let Some(file) = table.get(&disk).cloned().or_else(|| {
                    // An APFS container inside an image is a synthesized disk; use its store.
                    let store = d.get("APFSPhysicalStores")?.as_array()?.first()?.as_dictionary()?;
                    if image {
                        return None;
                    }
                    table.get(&whole(&s(store, "APFSPhysicalStore"))).cloned()
                }) else {
                    break;
                };
                image = true;
                let Some(st) = statfs(&file) else {
                    disk = String::new();
                    break;
                };
                disk = whole(&cstr(&st.f_mntfromname));
            }
            let devs = hw_of.get(&disk).cloned().unwrap_or_default();
            // Exactly one device means one failure point. RAID or Fusion sets have several.
            let single = (devs.len() == 1).then(|| devs[0]);
            let internal = d.get("Internal").and_then(|v| v.as_boolean()).unwrap_or(false);
            let name = single.map(|i| hws[i].name.clone()).unwrap_or_default();
            out.push(Volume {
                id,
                mount,
                fs: fs.clone(),
                kind: if image {
                    DriveKind::Unknown
                } else if internal {
                    DriveKind::Internal
                } else {
                    DriveKind::External
                },
                device: single.map(|i| format!("hw{i}")),
                hw_key: single.and_then(|i| hws[i].key.clone()),
                drive_name: if internal && !image {
                    "This Mac’s internal drive".into()
                } else if name.is_empty() {
                    label.clone()
                } else {
                    format!("{label} ({name})")
                },
                label,
                total,
                free,
                case_sensitive,
            });
        }
        // A disk image must not rename or re-type the real drive it is stored on.
        let real: HashMap<String, (DriveKind, String)> =
            out.iter().filter(|v| v.kind != DriveKind::Unknown).filter_map(|v| Some((v.device.clone()?, (v.kind.clone(), v.drive_name.clone())))).collect();
        for v in &mut out {
            if let Some((k, n)) = v.device.as_ref().and_then(|d| real.get(d)) {
                v.kind = k.clone();
                v.drive_name = n.clone();
            }
        }
        out
    }

    impl DriveProbe for OsProbe {
        fn volumes(&self) -> Vec<Volume> {
            briefly(self.fingerprint(), volumes)
        }
        fn fingerprint(&self) -> String {
            mounts().iter().map(|m| format!("{}|{}\n", m.0, m.1)).collect()
        }
        fn mount_of(&self, p: &Path) -> Option<PathBuf> {
            let m = cstr(&statfs(p)?.f_mntonname);
            Some(PathBuf::from(if m == "/" { "/System/Volumes/Data".into() } else { m }))
        }
        fn is_present(&self, _id: &str, mount: &Path, root: &Path) -> bool {
            // After an unplug the path is gone, or resolves to the disk that held the mount point.
            self.mount_of(root).is_some_and(|m| m == mount) && std::fs::read_dir(root).is_ok()
        }
        fn free_space(&self, p: &Path) -> Option<i64> {
            statfs(p).map(|s| s.f_bavail as i64 * s.f_bsize as i64)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn whole_disk_names() {
            assert_eq!(super::whole("/dev/disk7s2"), "disk7");
            assert_eq!(super::whole("disk3s1s1"), "disk3");
            assert_eq!(super::whole("/dev/disk10"), "disk10");
        }
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::*;

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain([0]).collect()
    }
    fn text(b: &[u16]) -> String {
        let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        std::ffi::OsString::from_wide(&b[..n]).to_string_lossy().into_owned()
    }
    const DRIVE_REMOTE: u32 = 4;

    fn guid_of(mount: &Path) -> Option<String> {
        let mut b = [0u16; 64];
        // SAFETY: NUL-terminated input, buffer length passed.
        let ok = unsafe { GetVolumeNameForVolumeMountPointW(wide(mount).as_ptr(), b.as_mut_ptr(), b.len() as u32) };
        (ok != 0).then(|| text(&b))
    }
    fn roots() -> Vec<PathBuf> {
        // SAFETY: no arguments.
        let mask = unsafe { GetLogicalDrives() };
        (0..26).filter(|i| mask & (1 << i) != 0).map(|i| PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char))).collect()
    }
    struct Dev(HANDLE);
    impl Drop for Dev {
        fn drop(&mut self) {
            // SAFETY: handle was opened by us and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
    fn open_device(path: &str) -> Option<Dev> {
        // Access 0 is enough for queries and needs no administrator rights.
        // SAFETY: valid string; other pointers may be null.
        let h = unsafe { CreateFileW(wide(Path::new(path)).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
        (h != INVALID_HANDLE_VALUE).then_some(Dev(h))
    }
    fn ioctl(d: &Dev, code: u32, input: &[u8]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; 4096];
        let mut n = 0u32;
        // SAFETY: both buffers are valid for the given lengths.
        let ok = unsafe { DeviceIoControl(d.0, code, input.as_ptr().cast(), input.len() as u32, out.as_mut_ptr().cast(), out.len() as u32, &mut n, std::ptr::null_mut()) };
        (ok != 0).then(|| {
            out.truncate(n as usize);
            out
        })
    }
    /// The one physical disk under a volume, or `None` if it spans several.
    fn disk_number(guid: &str) -> Option<u32> {
        let d = open_device(guid.trim_end_matches('\\'))?;
        let b = ioctl(&d, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[])?;
        // VOLUME_DISK_EXTENTS: count (u32), padding, then { disk (u32), pad, offset (i64), length (i64) }.
        let u32_at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()));
        let count = u32_at(0)? as usize;
        let first = u32_at(8)?;
        (0..count).all(|i| u32_at(8 + i * 24) == Some(first)).then_some(first)
    }
    struct Hw {
        key: Option<String>,
        name: String,
        bus: u32,
        removable_bus: bool,
    }
    fn hardware(n: u32) -> Option<Hw> {
        let d = open_device(&format!("\\\\.\\PhysicalDrive{n}"))?;
        // STORAGE_PROPERTY_QUERY { StorageDeviceProperty = 0, PropertyStandardQuery = 0 }
        let b = ioctl(&d, IOCTL_STORAGE_QUERY_PROPERTY, &[0u8; 12])?;
        // STORAGE_DEVICE_DESCRIPTOR: offsets at 12 (vendor), 16 (product), 24 (serial); bus at 28.
        let u = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).unwrap_or(0);
        let st = |o: usize| {
            let o = u(o) as usize;
            if o == 0 || o >= b.len() {
                return String::new();
            }
            let e = b[o..].iter().position(|c| *c == 0).map(|i| o + i).unwrap_or(b.len());
            String::from_utf8_lossy(&b[o..e]).trim().to_string()
        };
        let bus = u(28);
        Some(Hw { key: hw_key(&st(12), &st(16), &st(24)), name: format!("{} {}", st(12), st(16)).trim().to_string(), bus, removable_bus: matches!(bus, 4 | 7 | 12 | 13) })
    }

    pub fn volumes() -> Vec<Volume> {
        let mut out = vec![];
        for mount in roots() {
            let w = wide(&mount);
            // SAFETY: NUL-terminated root path.
            let ty = unsafe { GetDriveTypeW(w.as_ptr()) };
            let (mut label, mut fs, mut serial) = ([0u16; 261], [0u16; 64], 0u32);
            // SAFETY: buffer lengths are passed; unused outputs are null.
            let ok = unsafe {
                GetVolumeInformationW(w.as_ptr(), label.as_mut_ptr(), label.len() as u32, &mut serial, std::ptr::null_mut(), std::ptr::null_mut(), fs.as_mut_ptr(), fs.len() as u32)
            };
            if ok == 0 {
                continue; // Empty card reader, locked volume, and so on.
            }
            let (mut free, mut total) = (0u64, 0u64);
            // SAFETY: valid path and out-pointers.
            unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
            let letter = mount.to_string_lossy().trim_end_matches('\\').to_string();
            let mut name = text(&label);
            if name.is_empty() {
                name = if ty == DRIVE_REMOTE { "Network drive".into() } else { "Local Disk".into() };
            }
            let label = format!("{name} ({letter})");
            let base = Volume {
                id: String::new(),
                mount: mount.clone(),
                label: label.clone(),
                fs: text(&fs),
                kind: DriveKind::Unknown,
                device: None,
                hw_key: None,
                drive_name: label.clone(),
                total: total as i64,
                free: free as i64,
                case_sensitive: false,
            };
            if ty == DRIVE_REMOTE {
                out.push(Volume { id: format!("net:{serial:08x}:{name}"), kind: DriveKind::Network, ..base });
                continue;
            }
            let Some(guid) = guid_of(&mount) else { continue };
            let n = disk_number(&guid);
            let hw = n.and_then(hardware);
            // Bus 14/15 are virtual disks and 16 is a Storage Spaces pool: the drive underneath is unknown.
            let real = hw.as_ref().is_some_and(|h| !matches!(h.bus, 14..=16));
            let external = hw.as_ref().is_some_and(|h| h.removable_bus);
            out.push(Volume {
                id: guid,
                kind: if !real {
                    DriveKind::Unknown
                } else if external {
                    DriveKind::External
                } else {
                    DriveKind::Internal
                },
                device: if real { n.map(|n| format!("disk{n}")) } else { None },
                hw_key: if real { hw.as_ref().and_then(|h| h.key.clone()) } else { None },
                drive_name: hw.map(|h| h.name).filter(|n| !n.is_empty()).unwrap_or(label),
                ..base
            });
        }
        out
    }

    impl DriveProbe for OsProbe {
        fn volumes(&self) -> Vec<Volume> {
            briefly(self.fingerprint(), volumes)
        }
        fn fingerprint(&self) -> String {
            roots().iter().map(|r| format!("{}|{}\n", r.display(), guid_of(r).unwrap_or_default())).collect()
        }
        fn mount_of(&self, p: &Path) -> Option<PathBuf> {
            let p = strip_verbatim(p);
            let mut b = [0u16; 1024];
            // SAFETY: NUL-terminated input, buffer length passed.
            let ok = unsafe { GetVolumePathNameW(wide(&p).as_ptr(), b.as_mut_ptr(), b.len() as u32) };
            (ok != 0).then(|| PathBuf::from(text(&b).to_uppercase()))
        }
        fn is_present(&self, id: &str, mount: &Path, root: &Path) -> bool {
            (id.starts_with("net:") || guid_of(mount).as_deref() == Some(id)) && std::fs::read_dir(root).is_ok()
        }
        fn free_space(&self, p: &Path) -> Option<i64> {
            let mut free = 0u64;
            // SAFETY: valid path; unused outputs are null.
            let ok = unsafe { GetDiskFreeSpaceExW(wide(p).as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
            (ok != 0).then_some(free as i64)
        }
    }
    fn strip_verbatim(p: &Path) -> PathBuf {
        let s = p.to_string_lossy();
        PathBuf::from(s.strip_prefix(r"\\?\").filter(|r| !r.starts_with("UNC")).unwrap_or(&s))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl DriveProbe for OsProbe {
    // Other systems are not supported yet: one volume of unknown identity, so nothing
    // is ever claimed to be on a separate drive.
    fn volumes(&self) -> Vec<Volume> {
        vec![Volume {
            id: "root".into(),
            mount: "/".into(),
            label: "This computer".into(),
            fs: String::new(),
            kind: DriveKind::Unknown,
            device: None,
            hw_key: None,
            drive_name: "This computer".into(),
            total: 0,
            free: 0,
            case_sensitive: true,
        }]
    }
    fn fingerprint(&self) -> String {
        String::new()
    }
    fn is_present(&self, _: &str, _: &Path, root: &Path) -> bool {
        root.is_dir()
    }
    fn mount_of(&self, _: &Path) -> Option<PathBuf> {
        Some("/".into())
    }
    fn free_space(&self, _: &Path) -> Option<i64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn vol(id: &str, dev: Option<&str>, hw: Option<&str>) -> Volume {
        Volume {
            id: id.into(),
            mount: format!("/m/{id}").into(),
            label: id.into(),
            fs: "x".into(),
            kind: DriveKind::External,
            device: dev.map(Into::into),
            hw_key: hw.map(Into::into),
            drive_name: id.into(),
            total: 0,
            free: 0,
            case_sensitive: true,
        }
    }
    fn drive_of(db: &Connection, v: &str) -> (i64, bool) {
        db.query_row("SELECT d.id,d.known FROM volumes v JOIN drives d ON d.id=v.drive_id WHERE v.id=?", [v], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }
    #[test]
    fn partitions_share_one_drive() {
        let db = crate::db::open_memory().unwrap();
        register(&db, &[vol("a", Some("d1"), None), vol("b", Some("d1"), None), vol("c", Some("d2"), None)], 1).unwrap();
        assert_eq!(drive_of(&db, "a"), drive_of(&db, "b"));
        assert_ne!(drive_of(&db, "a"), drive_of(&db, "c"));
        // Reconnected under another transient name, one partition at a time: still one drive.
        register(&db, &[vol("b", Some("d9"), None)], 2).unwrap();
        assert_eq!(drive_of(&db, "a"), drive_of(&db, "b"));
    }
    #[test]
    fn drives_found_to_be_one_are_merged() {
        let db = crate::db::open_memory().unwrap();
        register(&db, &[vol("a", Some("d1"), None)], 1).unwrap();
        register(&db, &[vol("b", Some("d1"), None)], 2).unwrap();
        assert_ne!(drive_of(&db, "a").0, drive_of(&db, "b").0);
        register(&db, &[vol("a", Some("d3"), None), vol("b", Some("d3"), None)], 3).unwrap();
        assert_eq!(drive_of(&db, "a").0, drive_of(&db, "b").0);
    }
    #[test]
    fn unknown_hardware_is_marked_unknown() {
        let db = crate::db::open_memory().unwrap();
        register(&db, &[vol("nas", None, None)], 1).unwrap();
        assert!(!drive_of(&db, "nas").1);
    }
    #[test]
    fn junk_serials_are_ignored() {
        assert!(hw_key("v", "p", "000000000000").is_none());
        assert!(hw_key("v", "p", "0123456789ABCDEF").is_none());
        assert!(hw_key("v", "p", "S5GXNX0T12345").is_some());
    }
}
