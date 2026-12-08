/*
 * SPDX-FileCopyrightText: 2025-2026 TII (SSRC) and the Ghaf contributors
 * SPDX-License-Identifier: Apache-2.0
 */
use std::collections::HashMap;

/// Name and icon of a launcher in gui-vm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    pub name: String,
    pub icon: Option<String>,
}

/// Launchers by the VM and GIVC app name they start.
pub type Launchers = HashMap<(String, String), Launcher>;

pub fn load() -> Launchers {
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let mut out = Launchers::new();
    for dir in std::env::split_paths(&dirs) {
        let Ok(files) = std::fs::read_dir(dir.join("applications")) else {
            continue;
        };
        for path in files.flatten().map(|f| f.path()) {
            if path.extension().is_some_and(|e| e == "desktop")
                && let Ok(text) = std::fs::read_to_string(path)
                && let Some((key, launcher)) = parse(&text)
            {
                out.entry(key).or_insert(launcher);
            }
        }
    }
    out
}

fn parse(entry: &str) -> Option<((String, String), Launcher)> {
    let field = |key: &str| {
        entry
            .lines()
            .skip_while(|l| l.trim() != "[Desktop Entry]")
            .skip(1)
            .take_while(|l| !l.starts_with('['))
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim().to_string())
    };
    let exec = field("Exec")?;
    let words: Vec<&str> = exec.split_whitespace().collect();
    let key = words.windows(5).find_map(|w| match w {
        ["start", "app", "--vm", vm, app] => Some(((*vm).into(), (*app).into())),
        _ => None,
    })?;
    Some((
        key,
        Launcher {
            name: field("Name")?,
            icon: field("Icon"),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_givc_launchers_only() {
        let entry = |exec| {
            format!(
                "[Desktop Entry]\nExec={exec}\nIcon=teams\nName=Teams\n[Desktop Action x]\nName=X\n"
            )
        };
        let (key, launcher) = parse(&entry(
            "/bin/givc-cli --port 9001   start app --vm business-vm teams",
        ))
        .unwrap();
        assert_eq!(key, ("business-vm".into(), "teams".into()));
        assert_eq!(
            launcher,
            Launcher {
                name: "Teams".into(),
                icon: Some("teams".into())
            }
        );
        assert!(parse(&entry("cosmic-files")).is_none());
    }
}
