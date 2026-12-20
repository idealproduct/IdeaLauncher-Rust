//! GPU enumeration and per-executable GPU preference (Windows).

use crate::launcher::{normalize_gpu_adapter, GpuAdapterSummary};
use anyhow::{anyhow, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use std::path::Path;

static PNP_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)VEN_([0-9A-F]{4})&DEV_([0-9A-F]{4})&SUBSYS_([0-9A-F]{8})").unwrap()
});

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Controller {
    name: Option<String>,
    #[serde(rename = "PNPDeviceID")]
    pnp_device_id: Option<String>,
}

pub fn parse_controllers(json: &str) -> Result<Vec<GpuAdapterSummary>> {
    let value: serde_json::Value = serde_json::from_str(json.trim())?;
    let list: Vec<Controller> = if value.is_array() {
        serde_json::from_value(value)?
    } else {
        vec![serde_json::from_value(value)?]
    };
    let mut adapters: Vec<GpuAdapterSummary> = vec![];
    for controller in list {
        let Some(caps) = controller.pnp_device_id.as_deref().and_then(|id| PNP_RE.captures(id)) else {
            continue;
        };
        let (vendor, device, subsys) =
            (caps[1].to_uppercase(), caps[2].to_uppercase(), caps[3].to_uppercase());
        let id = format!("{vendor}&{device}&{subsys}");
        if adapters.iter().any(|a| a.id == id) {
            continue;
        }
        adapters.push(GpuAdapterSummary {
            id,
            name: controller
                .name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Unknown GPU".into()),
            vendor_id: vendor,
            device_id: device,
            subsys_id: subsys,
        });
    }
    Ok(adapters)
}

pub async fn gpu_adapters() -> Vec<GpuAdapterSummary> {
    if !cfg!(windows) {
        return vec![];
    }
    let output = crate::util::run_output(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "Get-CimInstance Win32_VideoController | Select-Object Name,PNPDeviceID | ConvertTo-Json -Compress",
        ],
    )
    .await;
    match output.and_then(|o| parse_controllers(&o)) {
        Ok(adapters) => adapters,
        Err(error) => {
            log::warn!("Failed to enumerate Windows GPU adapters: {error}");
            vec![]
        }
    }
}

pub async fn gpu_adapter_name(adapter: Option<&str>) -> String {
    let Some(adapter) = adapter else { return "系統自動選擇".into() };
    gpu_adapters()
        .await
        .into_iter()
        .find(|a| a.id == adapter)
        .map(|a| a.name)
        .unwrap_or_else(|| adapter.to_string())
}

/// Writes (or clears) `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`
/// for java.exe and javaw.exe.
pub async fn apply_gpu_preference(java: &Path, adapter: Option<&str>) -> Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    const KEY: &str = "HKCU\\Software\\Microsoft\\DirectX\\UserGpuPreferences";
    let java = java.to_string_lossy().to_string();
    let mut paths = vec![java.clone()];
    if java.to_lowercase().ends_with("\\java.exe") {
        paths.push(format!("{}javaw.exe", &java[..java.len() - "java.exe".len()]));
    }
    match adapter {
        None => {
            for path in paths {
                let _ = crate::util::run_output("reg.exe", &["delete", KEY, "/v", &path, "/f"]).await;
            }
        }
        Some(adapter) => {
            let normalized = normalize_gpu_adapter(adapter).ok_or_else(|| anyhow!("GPU adapter is invalid"))?;
            let preference = format!("SpecificAdapter={normalized};GpuPreference=1073741824;");
            for path in paths {
                crate::util::run_output("reg.exe", &["add", KEY, "/v", &path, "/t", "REG_SZ", "/d", &preference, "/f"])
                    .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_powershell_output() {
        let one = r#"{"Name":"NVIDIA GeForce RTX 4090","PNPDeviceID":"PCI\\VEN_10DE&DEV_2684&SUBSYS_16F310DE&REV_A1\\4&1"}"#;
        let adapters = parse_controllers(one).unwrap();
        assert_eq!(adapters[0].id, "10DE&2684&16F310DE");
        let many = r#"[{"Name":"A","PNPDeviceID":"PCI\\VEN_8086&DEV_A780&SUBSYS_0000000A"},{"Name":"Virtual","PNPDeviceID":"ROOT\\DISPLAY\\0000"}]"#;
        assert_eq!(parse_controllers(many).unwrap().len(), 1);
    }
}
