/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
//! Names of the processor and of the network hardware passed to net-vm.
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_vsock::{VsockAddr, VsockStream};

use crate::model::NET_VM;

const HOST_CID: u32 = 2;
const PORT: u32 = 2000;
const TIMEOUT: Duration = Duration::from_secs(5);
const PCI_CLASS_NETWORK: u32 = 2;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Device {
    vendor_name: Option<String>,
    device_name: Option<String>,
    product_name: Option<String>,
    vendor_id: Option<u32>,
    device_id: Option<u32>,
    pci_class: Option<u32>,
    vm: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Response {
    error: Option<String>,
    usb_devices: Option<Vec<Device>>,
    pci_devices: Option<Vec<Device>>,
}

async fn list(action: &str) -> Result<Response, String> {
    let call = async {
        let mut stream =
            BufReader::new(VsockStream::connect(VsockAddr::new(HOST_CID, PORT)).await?);
        stream
            .write_all(format!("{}\n", json!({ "action": action })).as_bytes())
            .await?;
        let mut line = String::new();
        stream.read_line(&mut line).await?;
        serde_json::from_str::<Response>(&line).map_err(std::io::Error::from)
    };
    let r = tokio::time::timeout(TIMEOUT, call)
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| e.to_string())?;
    match r.error {
        Some(e) => Err(e),
        None => Ok(r),
    }
}

/// Network hardware of net-vm, or None if the device manager lists none.
pub async fn network() -> Option<String> {
    let mut names = Vec::new();
    for action in ["pci_list", "usb_list"] {
        let r = list(action)
            .await
            .inspect_err(|e| tracing::warn!("device manager {action}: {e}"))
            .unwrap_or_default();
        for d in r.pci_devices.into_iter().chain(r.usb_devices).flatten() {
            if d.vm.as_deref() != Some(NET_VM)
                || d.pci_class.is_some_and(|c| c != PCI_CLASS_NETWORK)
            {
                continue;
            }
            let found = match (d.pci_class, d.vendor_id, d.device_id) {
                // ghaf-device-manager only has placeholder names for PCI devices.
                (Some(_), Some(v), Some(p)) => hwdb(v, p).await,
                _ => None,
            };
            names.extend(found.or_else(|| {
                Some(full_name(
                    &d.vendor_name?,
                    &d.device_name.or(d.product_name)?,
                ))
            }));
        }
    }
    (!names.is_empty()).then(|| names.join(", "))
}

async fn hwdb(vendor: u32, device: u32) -> Option<String> {
    let out = tokio::process::Command::new("systemd-hwdb")
        .args(["query", &format!("pci:v{vendor:08X}d{device:08X}")])
        .output()
        .await
        .ok()?;
    parse_hwdb(&String::from_utf8_lossy(&out.stdout))
}

fn parse_hwdb(out: &str) -> Option<String> {
    let field = |key: &str| out.lines().find_map(|l| l.strip_prefix(key));
    Some(full_name(
        field("ID_VENDOR_FROM_DATABASE=")?,
        field("ID_MODEL_FROM_DATABASE=")?,
    ))
}

fn full_name(vendor: &str, device: &str) -> String {
    let vendor = [" Corporation", " Corp.", ", Inc.", " Co., Ltd."]
        .iter()
        .find_map(|s| vendor.strip_suffix(s))
        .unwrap_or(vendor);
    format!("{vendor} {device}")
}

/// VMs see the host's processor model, so gui-vm's own is everyone's.
pub fn processor() -> Option<String> {
    parse_cpuinfo(&std::fs::read_to_string("/proc/cpuinfo").ok()?)
}

fn parse_cpuinfo(cpuinfo: &str) -> Option<String> {
    let name = cpuinfo
        .lines()
        .find(|l| l.starts_with("model name"))?
        .split_once(':')?
        .1
        .replace("(R)", "")
        .replace("(TM)", "");
    let name = name.split_once(" Gen ").map_or(&*name, |(_, n)| n);
    let name = name.split_once(" @ ").map_or(name, |(n, _)| n);
    Some(name.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_name_drops_marks_and_generation() {
        let parse = |n: &str| parse_cpuinfo(&format!("processor\t: 0\nmodel name\t: {n}\n"));
        assert_eq!(
            parse("13th Gen Intel(R) Core(TM) i7-1355U").as_deref(),
            Some("Intel Core i7-1355U")
        );
        assert_eq!(
            parse("AMD Ryzen 7 PRO 8840U w/ Radeon 780M Graphics").as_deref(),
            Some("AMD Ryzen 7 PRO 8840U w/ Radeon 780M Graphics")
        );
        assert_eq!(parse_cpuinfo("processor\t: 0\n"), None);
    }

    #[test]
    fn hwdb_output_gives_a_short_name() {
        let out = "ID_VENDOR_FROM_DATABASE=Intel Corporation\nID_MODEL_FROM_DATABASE=Raptor Lake PCH CNVi WiFi\n";
        assert_eq!(
            parse_hwdb(out).as_deref(),
            Some("Intel Raptor Lake PCH CNVi WiFi")
        );
        assert_eq!(parse_hwdb(""), None);
    }
}
