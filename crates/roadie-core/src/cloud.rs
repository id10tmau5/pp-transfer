// =============================================================================
// File        : cloud.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Finds the folders of cloud storage apps on this computer, the
//               same way for every service. Everything that needs to know
//               whether a folder is in the cloud asks here.
//
//               Mac: every folder in ~/Library/CloudStorage (where macOS puts
//               them) and iCloud Drive, then Dropbox's own list and the few
//               services that show up as a drive. Windows: folders registered
//               with Windows as synced, Explorer's sidebar entries and
//               OneDrive's accounts, then the same extras. A folder's name
//               alone only counts right inside the home folder, never on a
//               stick. Reads settings only; nothing is downloaded.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-24
// License     : MIT
// =============================================================================

use crate::paths;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One cloud folder on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudPlace {
    /// "Google Drive", with an account's name added when there are several.
    /// Never an e-mail address.
    pub name: String,
    /// The service alone.
    pub service: String,
    pub root: PathBuf,
    /// Looks like a drive of its own. Its free space and file system say
    /// nothing about the cloud, and online-only files can't be told apart.
    pub virtual_drive: bool,
}

/// Start of a folder's, app's or drive's name -> the service. Longer names
/// first where one starts like another.
const SERVICES: [(&str, &str); 21] = [
    ("onedrive-sharedlibraries", "SharePoint"),
    ("com~apple~clouddocs", "iCloud Drive"),
    ("synologydrive", "Synology Drive"),
    ("synology drive", "Synology Drive"),
    ("google drive", "Google Drive"),
    ("icloud drive", "iCloud Drive"),
    ("proton drive", "Proton Drive"),
    ("googledrive", "Google Drive"),
    ("iclouddrive", "iCloud Drive"),
    ("protondrive", "Proton Drive"),
    ("nextcloud", "Nextcloud"),
    ("jottacloud", "Jottacloud"),
    ("owncloud", "ownCloud"),
    ("onedrive", "OneDrive"),
    ("tresorit", "Tresorit"),
    ("dropbox", "Dropbox"),
    ("egnyte", "Egnyte"),
    ("pcloud", "pCloud"),
    ("mega", "MEGA"),
    ("sync", "Sync.com"),
    ("box", "Box"),
];

/// The service a name stands for: it has to be the whole name or be followed
/// by something that isn't a letter ("Box-Box", "OneDrive - Church").
fn known_service(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    SERVICES
        .iter()
        .find(|(start, _)| lower.strip_prefix(start).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric())))
        .map(|(_, service)| *service)
}

/// What's left of a folder name after the service: an organization or
/// "Personal". Nothing that could be someone's address.
fn account(name: &str) -> Option<String> {
    let rest = name.split_once(['-', '(', '!']).map(|(_, r)| r)?;
    let rest = rest.trim_matches([' ', '-', ')', '(']).trim();
    (!rest.is_empty() && !rest.contains('@') && rest.len() <= 60).then(|| rest.to_string())
}

struct Found {
    service: String,
    account: Option<String>,
    root: PathBuf,
    virtual_drive: bool,
}

/// A folder that an app registered, known by `name`. Services Roadie doesn't
/// know keep the start of their own name.
fn found(name: &str, root: PathBuf, virtual_drive: bool) -> Found {
    let own = || name.split(['-', '!']).next().unwrap_or(name).trim().to_string();
    let service = known_service(name).map(str::to_string).unwrap_or_else(own);
    let service = if service.is_empty() || service.contains('@') { "Cloud folder".into() } else { service };
    Found { service, account: account(name), root, virtual_drive }
}

/// Removes doubles (the same folder found twice, or through a link) and
/// names accounts where there are several of one service.
fn settle(list: Vec<Found>) -> Vec<CloudPlace> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut kept: Vec<Found> = Vec::new();
    for f in list {
        let real = paths::real_path(&f.root);
        if f.root.is_dir() && !seen.contains(&real) {
            seen.push(real);
            kept.push(f);
        }
    }
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for f in &kept {
        *count.entry(f.service.clone()).or_default() += 1;
    }
    let mut used: BTreeMap<String, usize> = BTreeMap::new();
    let mut names: Vec<String> = Vec::new();
    kept.into_iter()
        .map(|f| {
            let n = used.entry(f.service.clone()).or_default();
            *n += 1;
            let mut name = match (&f.account, count[&f.service]) {
                (_, 1) => f.service.clone(),
                (Some(a), _) => format!("{} ({a})", f.service),
                (None, _) if *n == 1 => f.service.clone(),
                (None, _) => format!("{} ({n})", f.service),
            };
            if names.contains(&name) {
                name = format!("{name} {n}");
            }
            names.push(name.clone());
            CloudPlace { name, service: f.service, root: f.root, virtual_drive: f.virtual_drive }
        })
        .collect()
}

fn folders_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(n, _)| !n.starts_with('.'))
        .collect();
    v.sort();
    v
}

/// Dropbox writes down where its folders are, wherever they were moved.
fn dropbox_list(info: &Path) -> Vec<Found> {
    let Ok(v) = crate::util::load_json::<serde_json::Value>(info, 1 << 20) else { return vec![] };
    let accounts = v.as_object().into_iter().flatten();
    accounts
        .filter_map(|(kind, a)| {
            let root = PathBuf::from(a.get("path")?.as_str()?);
            let account = match kind.as_str() {
                "personal" => Some("Personal".into()),
                _ => account(&root.file_name()?.to_string_lossy()).or(Some("Team".into())),
            };
            Some(Found { service: "Dropbox".into(), account, root, virtual_drive: false })
        })
        .collect()
}

/// Services that show up as a drive, by the drive's name.
fn cloud_drive(label: &str) -> Option<&'static str> {
    known_service(label).filter(|s| ["Google Drive", "pCloud", "Egnyte", "Tresorit"].contains(s))
}

/// Folders right in the home folder with a name only a cloud app gives.
/// ("Box", "Sync" and "MEGA" could be anyone's.)
fn by_name(home: &Path) -> Vec<Found> {
    let sure = |n: &str| known_service(n).is_some_and(|s| ["Dropbox", "OneDrive", "iCloud Drive"].contains(&s));
    folders_in(home).into_iter().filter(|(n, _)| sure(n)).map(|(n, p)| found(&n, p, false)).collect()
}

/// All cloud folders of this computer, looked up now.
pub fn find(home: &Path) -> Vec<CloudPlace> {
    let mut list = Vec::new();
    #[cfg(windows)]
    windows::add(home, &mut list);
    #[cfg(not(windows))]
    {
        list.extend(folders_in(&home.join("Library/CloudStorage")).into_iter().map(|(n, p)| found(&n, p, false)));
        let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        list.push(Found { service: "iCloud Drive".into(), account: None, root: icloud, virtual_drive: false });
        list.extend(dropbox_list(&home.join(".dropbox/info.json")));
        if cfg!(target_os = "macos") {
            let drives = folders_in(Path::new("/Volumes")).into_iter();
            list.extend(drives.filter(|(n, _)| cloud_drive(n).is_some()).map(|(n, p)| found(&n, p, true)));
        }
    }
    list.extend(by_name(home));
    settle(list)
}

/// The same, remembered for half a minute (asked for every folder shown).
pub fn places(home: &Path) -> Vec<CloudPlace> {
    type Seen = (Instant, PathBuf, Vec<CloudPlace>);
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((when, of, list)) = seen.as_ref() {
        if of == home && when.elapsed() < Duration::from_secs(30) {
            return list.clone();
        }
    }
    let list = find(home);
    *seen = Some((Instant::now(), home.to_path_buf(), list.clone()));
    list
}

/// The cloud folder that `path` is in, if any.
pub fn place_of(path: &Path) -> Option<CloudPlace> {
    // Where macOS puts them says enough, on any account's home folder.
    let text = path.to_string_lossy().replace('\\', "/");
    let mac = |marker: &str| text.find(marker).map(|at| (at + marker.len(), &text[at + marker.len()..]));
    let listed = dirs::home_dir().map(|h| places(&h)).unwrap_or_default();
    let real = paths::real_path(path);
    let inside = |p: &&CloudPlace| paths::is_inside(path, &p.root) || paths::is_inside(&real, &paths::real_path(&p.root));
    if let Some(p) = listed.iter().filter(inside).max_by_key(|p| p.root.components().count()) {
        return Some(p.clone());
    }
    if let Some((at, rest)) = mac("/Library/CloudStorage/") {
        let folder = rest.split('/').next().unwrap_or_default();
        let f = found(folder, PathBuf::from(&text[..at + folder.len()]), false);
        return (!folder.is_empty()).then_some(CloudPlace {
            name: f.service.clone(),
            service: f.service,
            root: f.root,
            virtual_drive: false,
        });
    }
    if let Some((at, _)) = mac("/Library/Mobile Documents/com~apple~CloudDocs") {
        let name = "iCloud Drive".to_string();
        return Some(CloudPlace { name: name.clone(), service: name, root: PathBuf::from(&text[..at]), virtual_drive: false });
    }
    None
}

/// A path to show or write in a report. A cloud folder's name can hold an
/// e-mail address: then it reads "Google Drive ▸ My Drive ▸ Shows".
pub fn shown(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if !text.contains('@') {
        return text;
    }
    let Some(place) = place_of(path).filter(|p| p.root.to_string_lossy().contains('@')) else { return text };
    let rest = paths::relative_path(path, &place.root).unwrap_or_default();
    std::iter::once(place.name.as_str()).chain(rest.split('/').filter(|p| !p.is_empty())).collect::<Vec<_>>().join(" ▸ ")
}

/// How each service names "keep these files on this computer".
pub fn offline_advice(service: &str) -> String {
    let menu = match service {
        "OneDrive" | "SharePoint" => "Always keep on this device",
        "iCloud Drive" if cfg!(windows) => "Always keep on this device",
        "iCloud Drive" => "Keep Downloaded",
        "Dropbox" => "Make available offline",
        "Google Drive" => "Offline access ▸ Available offline",
        "Box" if cfg!(windows) => "Always keep on this device",
        "pCloud" => return "In pCloud, set up Offline Access for the folder, then use the copy it makes on this computer.".into(),
        _ => {
            return format!(
                "Right-click the folder and choose the option that keeps it on this computer. In {service} it may be called “Make available offline”, “Always keep on this device” or “Keep Downloaded”."
            )
        }
    };
    format!("Right-click the folder and choose “{menu}” ({service}).")
}

#[cfg(windows)]
mod windows {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
        KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ,
    };

    /// An open registry key, for reading only.
    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the handle came from RegOpenKeyExW and is closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl Key {
        fn open(root: HKEY, path: &str) -> Option<Key> {
            let name = wide(path);
            let mut out: HKEY = std::ptr::null_mut();
            // SAFETY: NUL-terminated name; `out` is only used on success.
            let r = unsafe { RegOpenKeyExW(root, name.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut out) };
            (r == ERROR_SUCCESS).then_some(Key(out))
        }

        /// Names of the keys below this one, or of its values.
        fn names(&self, values: bool) -> Vec<String> {
            let mut out = Vec::new();
            for i in 0..4096u32 {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                let nul = std::ptr::null_mut();
                // SAFETY: `len` holds the buffer's size; unused outputs are null.
                let r = unsafe {
                    if values {
                        RegEnumValueW(
                            self.0,
                            i,
                            buf.as_mut_ptr(),
                            &mut len,
                            std::ptr::null(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    } else {
                        RegEnumKeyExW(
                            self.0,
                            i,
                            buf.as_mut_ptr(),
                            &mut len,
                            std::ptr::null(),
                            nul,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    }
                };
                if r != ERROR_SUCCESS {
                    break;
                }
                out.push(String::from_utf16_lossy(&buf[..len as usize]));
            }
            out
        }

        /// A text value ("" is the key's default one).
        fn text(&self, name: &str) -> Option<String> {
            let name = wide(name);
            let mut buf = [0u16; 2048];
            let mut bytes = (buf.len() * 2) as u32;
            let mut kind = 0u32;
            // SAFETY: `bytes` holds the buffer's size in bytes.
            let r = unsafe { RegQueryValueExW(self.0, name.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr().cast(), &mut bytes) };
            if r != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
                return None;
            }
            let used = &buf[..(bytes as usize / 2).min(buf.len())];
            let end = used.iter().position(|c| *c == 0).unwrap_or(used.len());
            let text = String::from_utf16_lossy(&used[..end]);
            Some(if kind == REG_EXPAND_SZ { expand(&text) } else { text }).filter(|t| !t.trim().is_empty())
        }
    }

    fn expand(s: &str) -> String {
        let from = wide(s);
        let mut buf = [0u16; 2048];
        // SAFETY: the buffer's size is given in characters.
        let n = unsafe { ExpandEnvironmentStringsW(from.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n > buf.len() {
            return s.to_string();
        }
        String::from_utf16_lossy(&buf[..n - 1])
    }

    /// This user's ID in Windows' lists: the profile whose folder is `home`.
    fn user_id(home: &Path) -> Option<String> {
        let list = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";
        let same = |p: String| paths::name_key(&p) == paths::name_key(&home.to_string_lossy());
        Key::open(HKEY_LOCAL_MACHINE, list)?
            .names(false)
            .into_iter()
            .find(|sid| Key::open(HKEY_LOCAL_MACHINE, &format!(r"{list}\{sid}")).and_then(|k| k.text("ProfileImagePath")).is_some_and(same))
    }

    pub fn add(home: &Path, list: &mut Vec<Found>) {
        // 1. Folders registered as synced for this user.
        let roots = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";
        if let (Some(k), Some(sid)) = (Key::open(HKEY_LOCAL_MACHINE, roots), user_id(home)) {
            for id in k.names(false).into_iter().filter(|id| id.contains(&sid)) {
                let folder = Key::open(HKEY_LOCAL_MACHINE, &format!(r"{roots}\{id}\UserSyncRoots")).and_then(|u| u.text(&sid));
                let Some(folder) = folder.map(PathBuf::from) else { continue };
                let provider = id.split('!').next().unwrap_or_default().to_string();
                let folder_name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut f = found(&provider, folder, false);
                f.account = account(&folder_name);
                list.push(f);
            }
        }
        // 2. Explorer's sidebar, for services Roadie knows.
        let sidebar = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Desktop\NameSpace";
        for id in Key::open(HKEY_CURRENT_USER, sidebar).map(|k| k.names(false)).unwrap_or_default() {
            let name = Key::open(HKEY_CURRENT_USER, &format!(r"{sidebar}\{id}"))
                .and_then(|k| k.text(""))
                .or_else(|| Key::open(HKEY_CURRENT_USER, &format!(r"Software\Classes\CLSID\{id}")).and_then(|k| k.text("")));
            let folder = Key::open(HKEY_CURRENT_USER, &format!(r"Software\Classes\CLSID\{id}\Instance\InitPropertyBag"))
                .and_then(|k| k.text("TargetFolderPath"));
            if let (Some(name), Some(folder)) = (name.filter(|n| known_service(n).is_some()), folder) {
                list.push(found(&name, PathBuf::from(folder), false));
            }
        }
        // 3. OneDrive's accounts, and the SharePoint libraries synced with them.
        let accounts = r"Software\Microsoft\OneDrive\Accounts";
        for id in Key::open(HKEY_CURRENT_USER, accounts).map(|k| k.names(false)).unwrap_or_default() {
            let Some(k) = Key::open(HKEY_CURRENT_USER, &format!(r"{accounts}\{id}")) else { continue };
            let own = k.text("UserFolder").map(PathBuf::from);
            let label = if id == "Personal" { Some("Personal".to_string()) } else { k.text("DisplayName").filter(|n| !n.contains('@')) };
            if let Some(root) = &own {
                list.push(Found { service: "OneDrive".into(), account: label, root: root.clone(), virtual_drive: false });
            }
            let mounts = Key::open(HKEY_CURRENT_USER, &format!(r"{accounts}\{id}\ScopeIdToMountPointPathCache"));
            for root in mounts.iter().flat_map(|m| m.names(true).into_iter().filter_map(|v| m.text(&v))).map(PathBuf::from) {
                if own.as_ref().is_none_or(|o| !paths::is_inside(&root, o)) {
                    let account = root.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.contains('@'));
                    list.push(Found { service: "SharePoint".into(), account, root, virtual_drive: false });
                }
            }
        }
        // 4. Apps with a list of their own.
        for base in [dirs::data_local_dir(), dirs::config_dir()].into_iter().flatten() {
            list.extend(dropbox_list(&base.join(r"Dropbox\info.json")));
        }
        if let Some(root) =
            dirs::data_local_dir().and_then(|d| std::fs::read_to_string(d.join(r"Box\Box\data\shell\sync_root_folder.txt")).ok())
        {
            list.push(found("Box", PathBuf::from(root.trim()), false));
        }
        // 5. Drives that belong to a cloud app.
        for root in crate::platform::other_drives() {
            let label = crate::platform::volume_label(&root).unwrap_or_default();
            if let Some(service) = cloud_drive(&label) {
                list.push(Found { service: service.into(), account: None, root, virtual_drive: true });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_told_from_lookalikes() {
        for (name, service) in [
            ("GoogleDrive-someone@example.com", "Google Drive"),
            ("Box-Box", "Box"),
            ("OneDrive - Grace Church", "OneDrive"),
            ("OneDrive-SharedLibraries-Grace", "SharePoint"),
            ("Dropbox (Team)", "Dropbox"),
            ("ProtonDrive-a@b.c", "Proton Drive"),
            ("iCloud Drive", "iCloud Drive"),
            ("Nextcloud", "Nextcloud"),
        ] {
            assert_eq!(known_service(name), Some(service), "{name}");
        }
        for name in ["Boxes", "Syncopation", "Megaphone", "Dropboxes", "Movies"] {
            assert_eq!(known_service(name), None, "{name}");
        }
        assert_eq!(account("OneDrive - Grace Church").as_deref(), Some("Grace Church"));
        assert_eq!(account("GoogleDrive-someone@example.com"), None);
    }

    #[cfg(unix)]
    #[test]
    fn every_service_is_found_the_same_way() {
        let home = std::env::temp_dir().join(format!("roadie-cloud-{}", crate::util::new_id()));
        let store = home.join("Library/CloudStorage");
        for f in [
            "GoogleDrive-a@example.com",
            "GoogleDrive-b@example.com",
            "Box-Box",
            "OneDrive-Personal",
            "OneDrive-Grace",
            "Nutstore-x",
            ".hidden",
        ] {
            std::fs::create_dir_all(store.join(f)).unwrap();
        }
        std::fs::create_dir_all(home.join("Library/Mobile Documents/com~apple~CloudDocs")).unwrap();
        std::fs::create_dir_all(home.join("Shows/Dropbox")).unwrap();
        std::fs::create_dir_all(home.join("Box")).unwrap();
        std::fs::create_dir_all(home.join("Elsewhere/DB")).unwrap();
        std::fs::create_dir_all(home.join(".dropbox")).unwrap();
        let info = serde_json::json!({ "personal": { "path": home.join("Elsewhere/DB") } });
        std::fs::write(home.join(".dropbox/info.json"), info.to_string()).unwrap();
        std::os::unix::fs::symlink(store.join("Box-Box"), home.join("OneDrive")).unwrap(); // found twice: once is enough
        let names: Vec<String> = find(&home).into_iter().map(|p| p.name).collect();
        assert_eq!(
            names,
            ["Box", "Google Drive", "Google Drive (2)", "Nutstore", "OneDrive (Grace)", "OneDrive (Personal)", "iCloud Drive", "Dropbox"]
        );
        assert!(names.iter().all(|n| !n.contains('@')));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn paths_are_recognized_and_shown_without_an_address() {
        let p = Path::new("/Users/a/Library/CloudStorage/GoogleDrive-a@example.com/My Drive/Shows");
        assert_eq!(place_of(p).unwrap().service, "Google Drive");
        assert_eq!(shown(p), "Google Drive ▸ My Drive ▸ Shows");
        let icloud = Path::new("/Users/a/Library/Mobile Documents/com~apple~CloudDocs/Shows");
        assert_eq!(place_of(icloud).unwrap().service, "iCloud Drive");
        assert!(place_of(Path::new("/Volumes/STICK/Dropbox/Shows")).is_none(), "a name alone proves nothing");
        assert_eq!(shown(Path::new("/Users/a/Desktop")), "/Users/a/Desktop");
    }
}
