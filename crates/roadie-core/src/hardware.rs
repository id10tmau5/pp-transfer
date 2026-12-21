// =============================================================================
// File        : hardware.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Documents displays, graphics and audio devices before any
//               change (macOS: system_profiler; Windows: CIM via PowerShell),
//               so both sides have a record of how screens and outputs were
//               set up. Serial numbers and vendor/product IDs are never read.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::model::Platform;
use crate::platform::powershell;
use crate::support::run_tool;
use crate::util;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub name: String,
    pub resolution: Option<String>,
    pub is_main: bool,
    pub is_mirrored: bool,
    pub connection: Option<String>,
    pub graphics: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub name: String,
    pub output_channels: Option<u32>,
    pub input_channels: Option<u32>,
    pub transport: Option<String>,
    pub is_default_output: bool,
    pub is_default_input: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareSummary {
    pub displays: Vec<DisplayInfo>,
    pub graphics: Vec<String>,
    pub audio: Vec<AudioDeviceInfo>,
    pub captured_at: String,
}

impl HardwareSummary {
    /// Plain-text record for archives and restore points.
    pub fn render(&self) -> String {
        let mut lines = vec!["DISPLAYS".to_string(), "-".repeat(40)];
        if self.displays.is_empty() {
            lines.push("(none reported)".into());
        }
        for d in &self.displays {
            let mut parts = vec![d.name.clone()];
            parts.extend(d.resolution.clone());
            if d.is_main {
                parts.push("main".into());
            }
            if d.is_mirrored {
                parts.push("mirrored".into());
            }
            parts.extend(d.connection.clone());
            if let Some(g) = &d.graphics {
                parts.push(format!("on {g}"));
            }
            lines.push(format!("- {}", parts.join(", ")));
        }
        lines.extend(["".to_string(), "AUDIO DEVICES".into(), "-".repeat(40)]);
        if self.audio.is_empty() {
            lines.push("(none reported)".into());
        }
        for a in &self.audio {
            let mut parts = vec![a.name.clone()];
            if let Some(o) = a.output_channels {
                parts.push(format!("{o} out"));
            }
            if let Some(i) = a.input_channels {
                parts.push(format!("{i} in"));
            }
            parts.extend(a.transport.clone());
            if a.is_default_output {
                parts.push("default output".into());
            }
            if a.is_default_input {
                parts.push("default input".into());
            }
            lines.push(format!("- {}", parts.join(", ")));
        }
        lines.push(String::new());
        lines.push(format!("Captured {} (UTC)", self.captured_at));
        lines.join("\n") + "\n"
    }
}

/// Captures this computer's displays and audio (a few seconds). None on failure.
pub fn capture() -> Option<HardwareSummary> {
    match Platform::current() {
        Platform::Macos => {
            let out =
                run_tool("/usr/sbin/system_profiler", &["-json", "-detailLevel", "mini", "SPDisplaysDataType", "SPAudioDataType"]).ok()?;
            if out.status != 0 {
                return None;
            }
            parse_macos(&out.stdout)
        }
        Platform::Windows => {
            let script = "$v = @(Get-CimInstance Win32_VideoController | Select-Object Name,CurrentHorizontalResolution,CurrentVerticalResolution,CurrentRefreshRate); \
                Add-Type -AssemblyName System.Windows.Forms; \
                $s = @([System.Windows.Forms.Screen]::AllScreens | ForEach-Object { [pscustomobject]@{ Name = $_.DeviceName; Width = $_.Bounds.Width; Height = $_.Bounds.Height; Primary = $_.Primary } }); \
                $a = @(Get-CimInstance Win32_SoundDevice | Select-Object Name,Status); \
                [pscustomobject]@{ Video = $v; Screens = $s; Audio = $a } | ConvertTo-Json -Depth 4 -Compress";
            parse_windows(&powershell(script)?)
        }
        Platform::Other => None,
    }
}

fn friendly(raw: &str) -> String {
    for prefix in ["coreaudio_device_type_", "spdisplays_", "spaudio_"] {
        if let Some(r) = raw.strip_prefix(prefix) {
            return r.replace('_', " ");
        }
    }
    raw.to_string()
}

/// Parses macOS `system_profiler -json` output.
pub fn parse_macos(json: &str) -> Option<HardwareSummary> {
    let root: Value = serde_json::from_str(json).ok()?;
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let mut displays = Vec::new();
    let mut graphics = Vec::new();
    for gpu in root.get("SPDisplaysDataType").and_then(Value::as_array).into_iter().flatten() {
        let name = s(gpu, "sppci_model").or_else(|| s(gpu, "_name"));
        if let Some(n) = &name {
            graphics.push(n.clone());
        }
        for d in gpu.get("spdisplays_ndrvs").and_then(Value::as_array).into_iter().flatten() {
            displays.push(DisplayInfo {
                name: s(d, "_name").unwrap_or_else(|| "Display".into()),
                resolution: s(d, "_spdisplays_resolution").or_else(|| s(d, "spdisplays_resolution")),
                is_main: s(d, "spdisplays_main").as_deref() == Some("spdisplays_yes"),
                is_mirrored: s(d, "spdisplays_mirror").as_deref() == Some("spdisplays_on"),
                connection: s(d, "spdisplays_connection_type").map(|c| friendly(&c)),
                graphics: name.clone(),
            });
        }
    }
    let mut audio = Vec::new();
    for group in root.get("SPAudioDataType").and_then(Value::as_array).into_iter().flatten() {
        for d in group.get("_items").and_then(Value::as_array).into_iter().flatten() {
            audio.push(AudioDeviceInfo {
                name: s(d, "_name").unwrap_or_else(|| "Audio device".into()),
                output_channels: d.get("coreaudio_device_output").and_then(Value::as_u64).map(|v| v as u32),
                input_channels: d.get("coreaudio_device_input").and_then(Value::as_u64).map(|v| v as u32),
                transport: s(d, "coreaudio_device_transport").map(|t| friendly(&t)),
                is_default_output: s(d, "coreaudio_default_audio_output_device").as_deref() == Some("spaudio_yes"),
                is_default_input: s(d, "coreaudio_default_audio_input_device").as_deref() == Some("spaudio_yes"),
            });
        }
    }
    Some(HardwareSummary { displays, graphics, audio, captured_at: util::now_rfc3339() })
}

/// Parses the Windows PowerShell JSON (single objects or arrays).
pub fn parse_windows(json: &str) -> Option<HardwareSummary> {
    let root: Value = serde_json::from_str(json.trim()).ok()?;
    fn list(v: Option<&Value>) -> Vec<Value> {
        match v {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => vec![],
            Some(other) => vec![other.clone()],
        }
    }
    let gpus = list(root.get("Video"));
    let graphics: Vec<String> = gpus.iter().filter_map(|g| g.get("Name").and_then(Value::as_str).map(str::to_string)).collect();
    let displays = list(root.get("Screens"))
        .iter()
        .map(|sc| DisplayInfo {
            name: sc.get("Name").and_then(Value::as_str).unwrap_or("Display").trim_start_matches("\\\\.\\").to_string(),
            resolution: match (sc.get("Width").and_then(Value::as_u64), sc.get("Height").and_then(Value::as_u64)) {
                (Some(w), Some(h)) => Some(format!("{w} x {h}")),
                _ => None,
            },
            is_main: sc.get("Primary").and_then(Value::as_bool).unwrap_or(false),
            is_mirrored: false,
            connection: None,
            graphics: graphics.first().cloned(),
        })
        .collect();
    let audio = list(root.get("Audio"))
        .iter()
        .map(|a| AudioDeviceInfo {
            name: a.get("Name").and_then(Value::as_str).unwrap_or("Audio device").to_string(),
            output_channels: None,
            input_channels: None,
            transport: a.get("Status").and_then(Value::as_str).map(str::to_string),
            is_default_output: false,
            is_default_input: false,
        })
        .collect();
    Some(HardwareSummary { displays, graphics, audio, captured_at: util::now_rfc3339() })
}

/// Short comparison lines (empty = same layout).
pub fn differences(source: &HardwareSummary, here: &HardwareSummary) -> Vec<String> {
    let mut out = Vec::new();
    if source.displays.len() != here.displays.len() {
        out.push(format!("Displays: {} on the source computer, {} here.", source.displays.len(), here.displays.len()));
    }
    let res = |h: &HardwareSummary| {
        let mut v: Vec<String> = h.displays.iter().filter_map(|d| d.resolution.clone()).collect();
        v.sort();
        v
    };
    let (sr, hr) = (res(source), res(here));
    if sr != hr && !sr.is_empty() {
        out.push(format!("Screen resolutions differ (source: {}; here: {}).", sr.join("; "), hr.join("; ")));
    }
    let names = |h: &HardwareSummary| -> std::collections::BTreeSet<String> {
        h.audio.iter().filter(|a| a.output_channels.unwrap_or(1) > 0).map(|a| a.name.clone()).collect()
    };
    let missing: Vec<String> = names(source).difference(&names(here)).cloned().collect();
    if !missing.is_empty() {
        out.push(format!("Audio outputs not on this computer: {}.", missing.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both() {
        let mac = r#"{"SPDisplaysDataType":[{"_name":"Apple M2","sppci_model":"Apple M2","spdisplays_ndrvs":[
          {"_name":"Color LCD","_spdisplays_resolution":"2560 x 1664 Retina","spdisplays_main":"spdisplays_yes","spdisplays_connection_type":"spdisplays_internal"},
          {"_name":"Projector","_spdisplays_resolution":"1920 x 1080 @ 60.00Hz"}]}],
          "SPAudioDataType":[{"_items":[{"_name":"Behringer UMC","coreaudio_device_output":2,"coreaudio_device_transport":"coreaudio_device_type_usb","coreaudio_default_audio_output_device":"spaudio_yes"}]}]}"#;
        let h = parse_macos(mac).unwrap();
        assert_eq!(h.displays.len(), 2);
        assert!(h.displays[0].is_main);
        assert_eq!(h.audio[0].transport.as_deref(), Some("usb"));
        assert!(h.render().contains("Projector"));
        let win = r#"{"Video":{"Name":"NVIDIA RTX","CurrentHorizontalResolution":1920},"Screens":[{"Name":"\\\\.\\DISPLAY1","Width":1920,"Height":1080,"Primary":true}],"Audio":{"Name":"Realtek","Status":"OK"}}"#;
        let w = parse_windows(win).unwrap();
        assert_eq!(w.displays[0].name, "DISPLAY1");
        assert_eq!(w.graphics, vec!["NVIDIA RTX"]);
        assert_eq!(w.audio.len(), 1);
        let mut fewer = h.clone();
        fewer.displays.pop();
        assert!(!differences(&h, &fewer).is_empty());
    }
}
