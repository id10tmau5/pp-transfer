// =============================================================================
// File        : prefs.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Keeps secrets out of transferred ProPresenter preferences.
//               ProPresenter's macOS preferences hold the ProPresenter
//               Remote and Stage passwords, this computer's cloud
//               collaboration identity and updater state, plus settings
//               that describe that one computer (its network name, crash
//               report ID, license acceptance, version markers, and where it
//               keeps its show). They are removed before preferences go into
//               an archive (nested dictionaries included), and on import the
//               receiving computer keeps its own values. Works on XML property
//               lists (plutil converts binary ones first); a small parser keeps
//               every other entry byte for byte. On Windows, whole preference
//               files that hold sign-ins, devices, screens or the show
//               location (WINDOWS_PRIVATE_PREFS) never leave the computer.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-22
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use crate::support;
use std::path::Path;

/// Windows preference files that may hold sign-ins, network passwords or
/// this computer's own screen setup. They're left out of an export.
pub const WINDOWS_PRIVATE_PREFS: [&str; 5] = [
    "NetworkPreferences.proPref",
    "CommunicationsPreferences.proPref",
    "ServicesPreferences.proPref",
    "DisplayPreferences.proPref",
    // Where this PC's show folder lives (each computer keeps its own).
    "PathSettings.proPaths",
];

/// Preferences that describe one computer (seen in ProPresenter 22's
/// preferences). Each computer keeps its own.
pub const THIS_COMPUTER_KEYS: [&str; 14] = [
    // Where this Mac's show lives (userWorkspaces holds a file:// URL with
    // this Mac's user name): each computer keeps its own.
    "applicationShowDirectory",
    "userWorkspaces",
    "networkName",
    "BugsnagUserName",
    "userHasAcceptedSLA",
    "MultiTracksSubscriptionState",
    "windowPreviewScreenID",
    "hasUnfinishedCapture",
    "isFirstLaunch",
    "lastOpenedVersion",
    "highestOpenedVersion",
    "highestWhatsNewVersionShownKey",
    "hasSeenCloudCollabOnboarding",
    "temporaryForAutomation-AppDidBecomeReady",
];

/// True for a preference that must never move to another computer:
/// passwords and secrets, the cloud collaboration identity
/// (CRDTPeerIdentifier), Sparkle updater state (SU...) and settings that
/// describe one computer (THIS_COMPUTER_KEYS).
pub fn is_secret_key(key: &str) -> bool {
    if THIS_COMPUTER_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key)) {
        return true;
    }
    let l = key.to_ascii_lowercase();
    // Sparkle's keys are CamelCase after "SU" (SUEnableAutomaticChecks).
    let rest: Vec<char> = key.chars().skip(2).take(2).collect();
    let sparkle = key.starts_with("SU") && rest.len() == 2 && rest[0].is_ascii_uppercase() && rest[1].is_ascii_lowercase();
    sparkle
        || l.contains("password")
        || l.contains("passcode")
        || l.contains("secret")
        || l.contains("token")
        || l.contains("apikey")
        || l.contains("credential")
        || l.contains("privatekey")
        || l.contains("peeridentifier")
        || l.starts_with("crdt")
}

/// True for a Windows preference file that is left out of an export.
pub fn is_windows_private_file(name: &str) -> bool {
    WINDOWS_PRIVATE_PREFS.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// One top-level entry of an XML property list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The key, with XML entities decoded.
    pub key: String,
    /// The `<key>...</key>` element and its value element, exactly as found.
    pub raw: String,
}

/// An XML property list whose root is a dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlistDict {
    head: String,
    pub entries: Vec<Entry>,
    tail: String,
}

impl PlistDict {
    /// Parses an XML property list. None if it isn't one with a dictionary
    /// at the root (callers then fail safe).
    pub fn parse(xml: &str) -> Option<PlistDict> {
        let open = find_tag(xml, 0, "dict")?;
        if xml[open.1 - 2..open.1].ends_with("/>") {
            return Some(PlistDict { head: xml[..open.1].to_string(), entries: vec![], tail: xml[open.1..].to_string() });
        }
        let head = xml[..open.1].to_string();
        // `pos` is where the next entry's text begins (whitespace and
        // comments before a key stay with that key); `cur` scans ahead.
        let mut pos = open.1;
        let mut cur = pos;
        let mut entries = Vec::new();
        loop {
            let lt = cur + xml[cur..].find('<')?;
            if xml[lt..].starts_with("</dict>") {
                // Keep the whitespace before </dict> with the tail.
                return Some(PlistDict { head, entries, tail: xml[pos..].to_string() });
            }
            if xml[lt..].starts_with("<!--") {
                cur = lt + xml[lt..].find("-->")? + 3;
                continue;
            }
            if !xml[lt..].starts_with("<key>") {
                return None;
            }
            let key_end = lt + xml[lt..].find("</key>")? + "</key>".len();
            let key = unescape(&xml[lt + "<key>".len()..key_end - "</key>".len()]);
            let value_start = key_end + xml[key_end..].find('<')?;
            let value_end = element_end(xml, value_start)?;
            entries.push(Entry { key, raw: xml[pos..value_end].to_string() });
            pos = value_end;
            cur = value_end;
        }
    }

    pub fn render(&self) -> String {
        let mut s = self.head.clone();
        for e in &self.entries {
            s.push_str(&e.raw);
        }
        s.push_str(&self.tail);
        s
    }

    pub fn keys(&self) -> Vec<&str> {
        self.entries.iter().map(|e| e.key.as_str()).collect()
    }

    /// Removes secret entries, including inside nested dictionaries
    /// (reported as "outer.inner"); returns their keys. Lists aren't
    /// searched: ProPresenter keeps no secrets in them.
    pub fn remove_secrets(&mut self) -> Vec<String> {
        let mut removed: Vec<String> = self.entries.iter().filter(|e| is_secret_key(&e.key)).map(|e| e.key.clone()).collect();
        self.entries.retain(|e| !is_secret_key(&e.key));
        for e in &mut self.entries {
            if let Some((v, mut inner)) = nested(&e.raw) {
                let gone = inner.remove_secrets();
                if !gone.is_empty() {
                    e.raw = format!("{}{}", &e.raw[..v], inner.render());
                    removed.extend(gone.into_iter().map(|g| format!("{}.{g}", e.key)));
                }
            }
        }
        removed
    }

    /// Copies `other`'s secret entries in (replacing any of the same key),
    /// nested dictionaries included.
    pub fn keep_secrets_from(&mut self, other: &PlistDict) -> Vec<String> {
        let mut kept = Vec::new();
        for e in other.entries.iter().filter(|e| !is_secret_key(&e.key)) {
            let Some((at, theirs)) = nested(&e.raw) else { continue };
            let mine = self.entries.iter_mut().find(|x| x.key == e.key);
            let inner_kept = match mine {
                Some(m) => match nested(&m.raw) {
                    Some((v, mut inner)) => {
                        let k = inner.keep_secrets_from(&theirs);
                        if !k.is_empty() {
                            m.raw = format!("{}{}", &m.raw[..v], inner.render());
                        }
                        k
                    }
                    None => vec![], // a different kind of value came in
                },
                None => {
                    let mut only = PlistDict { head: "<dict>".into(), entries: vec![], tail: "\n</dict>".into() };
                    let k = only.keep_secrets_from(&theirs);
                    if !k.is_empty() {
                        self.entries.push(Entry { key: e.key.clone(), raw: format!("{}{}", &e.raw[..at], only.render()) });
                    }
                    k
                }
            };
            kept.extend(inner_kept.into_iter().map(|k| format!("{}.{k}", e.key)));
        }
        for e in other.entries.iter().filter(|e| is_secret_key(&e.key)) {
            self.entries.retain(|x| x.key != e.key);
            let mut raw = e.raw.clone();
            if !raw.starts_with(['\n', '\t', ' ', '\r']) {
                raw.insert(0, '\n');
            }
            self.entries.push(Entry { key: e.key.clone(), raw });
            kept.push(e.key.clone());
        }
        kept
    }
}

/// Where an entry's value starts, and the value itself if it's a dictionary.
fn nested(raw: &str) -> Option<(usize, PlistDict)> {
    let at = raw.find("</key>")? + "</key>".len();
    let v = at + raw[at..].find('<')?;
    if !raw[v..].starts_with("<dict>") {
        return None;
    }
    PlistDict::parse(&raw[v..]).map(|d| (v, d))
}

/// (start, end) of the first `<name>` or `<name/>` tag at or after `from`.
fn find_tag(xml: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let mut pos = from;
    loop {
        let lt = pos + xml[pos..].find('<')?;
        let gt = lt + xml[lt..].find('>')? + 1;
        let inner = xml[lt + 1..gt - 1].trim_end_matches('/').trim();
        if inner == name {
            return Some((lt, gt));
        }
        pos = gt;
    }
}

/// End of the element that starts at `start` (handles nesting and `<x/>`).
fn element_end(xml: &str, start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut pos = start;
    loop {
        let lt = pos + xml[pos..].find('<')?;
        let gt = lt + xml[lt..].find('>')? + 1;
        let tag = &xml[lt..gt];
        if tag.starts_with("<!--") {
            pos = lt + xml[lt..].find("-->")? + 3;
            continue;
        }
        if tag.ends_with("/>") {
            // self-closing: no change in depth
        } else if tag.starts_with("</") {
            depth -= 1;
        } else {
            depth += 1;
        }
        pos = gt;
        if depth == 0 {
            return Some(pos);
        }
        if depth < 0 {
            return None;
        }
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// macOS: turns `path` into an XML property list in place.
fn to_xml(path: &Path) -> Result<()> {
    support::require_tool("/usr/bin/plutil", &["-convert", "xml1", &path.to_string_lossy()]).map(|_| ())
}

fn read_dict(path: &Path) -> Result<PlistDict> {
    to_xml(path)?;
    let xml = std::fs::read_to_string(path)?;
    PlistDict::parse(&xml).ok_or_else(|| RoadieError::Unsupported(format!("{} isn't a preferences list Roadie can read", path.display())))
}

fn write_dict(path: &Path, d: &PlistDict) -> Result<()> {
    std::fs::write(path, d.render())?;
    support::require_tool("/usr/bin/plutil", &["-lint", "-s", &path.to_string_lossy()]).map(|_| ())
}

/// macOS: removes secrets from an exported preferences file in place.
/// Returns what was removed. An error means the file must not be used.
pub fn strip_file(path: &Path) -> Result<Vec<String>> {
    let mut d = read_dict(path)?;
    let removed = d.remove_secrets();
    write_dict(path, &d)?;
    Ok(removed)
}

/// macOS: writes `out`, the incoming preferences without secrets plus this
/// computer's own secrets from `current` (its exported preferences, if
/// any). `scratch` is a writable folder for a temporary copy.
pub fn merge_for_import(incoming: &Path, current: Option<&Path>, out: &Path, scratch: &Path) -> Result<Vec<String>> {
    std::fs::copy(incoming, out)?;
    let mut d = read_dict(out)?;
    d.remove_secrets();
    let mut kept = Vec::new();
    if let Some(cur) = current {
        let copy = scratch.join(format!("current-{}.plist", crate::util::new_id()));
        std::fs::copy(cur, &copy)?;
        let result = read_dict(&copy).map(|c| d.keep_secrets_from(&c));
        let _ = std::fs::remove_file(&copy);
        kept = result?;
    }
    write_dict(out, &d)?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CRDTPeerIdentifier</key>
	<string>abc</string>
	<key>proRemotePassword</key>
	<string>1234</string>
	<key>SUEnableAutomaticChecks</key>
	<true/>
	<key>SUNNY &amp; dry</key>
	<integer>1</integer>
	<key>recentThemes</key>
	<array>
		<dict>
			<key>stagePassword</key>
			<string>in a list stays</string>
		</dict>
		<string>x</string>
	</array>
	<key>remote</key>
	<dict>
		<key>proRemotePassword</key>
		<string>nested secret</string>
		<key>port</key>
		<integer>1025</integer>
	</dict>
	<key>empty</key>
	<dict/>
	<!-- a comment -->
	<key>stagePassword</key>
	<string>9</string>
</dict>
</plist>
"#;

    #[test]
    fn secrets_are_recognized() {
        for k in [
            "proRemotePassword",
            "stagePassword",
            "CRDTPeerIdentifier",
            "SULastCheckTime",
            "someApiKey",
            "AuthToken",
            "networkName",
            "BugsnagUserName",
            "userHasAcceptedSLA",
        ] {
            assert!(is_secret_key(k), "{k}");
        }
        assert!(is_secret_key("userWorkspaces") && is_secret_key("applicationShowDirectory"), "each computer keeps its own show folder");
        assert!(is_windows_private_file("PathSettings.proPaths"));
        for k in ["SUNNY & dry", "Su", "searchPaths", "networkPort", "stageEnabled"] {
            assert!(!is_secret_key(k), "{k}");
        }
        assert!(is_windows_private_file("networkpreferences.proPref"));
        assert!(is_windows_private_file("ServicesPreferences.proPref"));
        assert!(is_windows_private_file("DisplayPreferences.proPref"));
        assert!(!is_windows_private_file("AppPreferences.proPref"));
    }

    #[test]
    fn parse_round_trips_and_strips() {
        let mut d = PlistDict::parse(XML).unwrap();
        assert_eq!(d.render(), XML, "nothing changes until asked");
        assert_eq!(
            d.keys(),
            [
                "CRDTPeerIdentifier",
                "proRemotePassword",
                "SUEnableAutomaticChecks",
                "SUNNY & dry",
                "recentThemes",
                "remote",
                "empty",
                "stagePassword"
            ]
        );
        let removed = d.remove_secrets();
        assert_eq!(
            removed,
            ["CRDTPeerIdentifier", "proRemotePassword", "SUEnableAutomaticChecks", "stagePassword", "remote.proRemotePassword"]
        );
        let out = d.render();
        assert!(!out.contains("1234") && !out.contains("abc") && !out.contains(">9<") && !out.contains("nested secret"));
        assert!(out.contains("<integer>1025</integer>"), "the rest of a nested dictionary stays");
        assert!(out.contains("in a list stays"), "lists aren't searched");
        let again = PlistDict::parse(&out).unwrap();
        assert_eq!(again.keys(), ["SUNNY & dry", "recentThemes", "remote", "empty"]);
    }

    #[test]
    fn the_receiving_computer_keeps_its_own_secrets() {
        let mut incoming = PlistDict::parse(XML).unwrap();
        incoming.remove_secrets();
        let current = PlistDict::parse(
            "<plist version=\"1.0\">\n<dict>\n\t<key>stagePassword</key>\n\t<string>mine</string>\n\t<key>other</key>\n\t<string>theirs</string>\n</dict>\n</plist>\n",
        )
        .unwrap();
        let kept = incoming.keep_secrets_from(&current);
        assert_eq!(kept, ["stagePassword"]);
        let out = PlistDict::parse(&incoming.render()).unwrap();
        assert_eq!(out.keys(), ["SUNNY & dry", "recentThemes", "remote", "empty", "stagePassword"]);
        assert!(out.render().contains("mine") && !out.render().contains("theirs"));
    }

    #[test]
    fn empty_and_bad_lists() {
        let d = PlistDict::parse("<plist version=\"1.0\"><dict/></plist>").unwrap();
        assert!(d.entries.is_empty());
        assert!(PlistDict::parse("<plist><array></array></plist>").is_none());
        assert!(PlistDict::parse("<plist><dict><string>no key</string></dict></plist>").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_preferences_round_trip_on_macos() {
        let dir = std::env::temp_dir().join(format!("roadie-prefs-{}", crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.plist");
        std::fs::write(&src, XML).unwrap();
        // Make it binary, the way defaults usually writes it.
        support::require_tool("/usr/bin/plutil", &["-convert", "binary1", &src.to_string_lossy()]).unwrap();
        let removed = strip_file(&src).unwrap();
        assert_eq!(removed.len(), 5);
        let current = dir.join("current.plist");
        std::fs::write(&current, "<plist version=\"1.0\"><dict><key>proRemotePassword</key><string>here</string></dict></plist>").unwrap();
        let out = dir.join("out.plist");
        let kept = merge_for_import(&src, Some(&current), &out, &dir).unwrap();
        assert_eq!(kept, ["proRemotePassword"]);
        let text = std::fs::read_to_string(&out).unwrap();
        // Ordinary settings travel; secrets and the show-folder settings stay put.
        assert!(text.contains("here") && text.contains("recentThemes"));
        assert!(!text.contains("CRDT") && !text.contains("userWorkspaces"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nested_secrets_of_this_mac_are_kept() {
        let dict = |body: &str| PlistDict::parse(&format!("<plist><dict>{body}</dict></plist>")).unwrap();
        let mine = dict("<key>remote</key><dict><key>proRemotePassword</key><string>mine</string><key>port</key><integer>1</integer></dict><key>other</key><dict><key>apiToken</key><string>t</string><key>z</key><true/></dict>");
        let mut incoming = dict("<key>remote</key><dict><key>port</key><integer>2</integer></dict>");
        let kept = incoming.keep_secrets_from(&mine);
        assert_eq!(kept, ["remote.proRemotePassword", "other.apiToken"]);
        let out = incoming.render();
        assert!(out.contains("<string>mine</string>") && out.contains("<integer>2</integer>") && !out.contains("<integer>1</integer>"));
        assert!(out.contains("apiToken") && !out.contains("<key>z</key>"), "only the secret is carried over");
        assert!(PlistDict::parse(&out).is_some());
    }
}
