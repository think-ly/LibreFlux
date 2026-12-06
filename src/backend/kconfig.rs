//! Minimal reading and editing of KDE config files (`kwinrc`), changing only
//! the requested keys and keeping everything else as it was

use std::fs;
use std::io;
use std::path::Path;

use crate::config::write_atomic;

fn is_group_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn key_of(line: &str) -> Option<&str> {
    let (k, _) = line.split_once('=')?;
    // Strip KDE's `[$e]`/`[$i]` markers and whitespace
    Some(k.split('[').next().unwrap_or(k).trim())
}

pub fn read(path: &Path, group: &str, key: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let header = format!("[{group}]");
    let mut in_group = false;
    for line in text.lines() {
        if is_group_header(line) {
            in_group = line.trim() == header;
        } else if in_group && key_of(line) == Some(key) {
            return line.split_once('=').map(|(_, v)| v.trim().to_string());
        }
    }
    None
}

/// Set `key` in `[group]` to `value`, or remove it with `None`
pub fn write(path: &Path, group: &str, key: &str, value: Option<&str>) -> io::Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let header = format!("[{group}]");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();

    let start = lines.iter().position(|l| l.trim() == header);
    match start {
        Some(start) => {
            let end = lines[start + 1..]
                .iter()
                .position(|l| is_group_header(l))
                .map_or(lines.len(), |i| start + 1 + i);
            let existing = (start + 1..end).find(|&i| key_of(&lines[i]) == Some(key));
            match (existing, value) {
                (Some(i), Some(v)) => lines[i] = format!("{key}={v}"),
                (Some(i), None) => {
                    lines.remove(i);
                }
                (None, Some(v)) => {
                    // After the group's last non-blank line
                    let mut at = end;
                    while at > start + 1 && lines[at - 1].trim().is_empty() {
                        at -= 1;
                    }
                    lines.insert(at, format!("{key}={v}"));
                }
                (None, None) => return Ok(()),
            }
        }
        None => {
            let Some(v) = value else { return Ok(()) };
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(header);
            lines.push(format!("{key}={v}"));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    write_atomic(path, out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, body: &str) -> std::path::PathBuf {
        let p =
            std::env::temp_dir().join(format!("libreflux-kconfig-{name}-{}", std::process::id()));
        fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn edits_only_the_key() {
        let p = tmp(
            "edit",
            "[Compositing]\nBackend=OpenGL\n\n[NightColor]\nActive=false\nMode=Times\n\n[Plugins]\nblurEnabled=true\n",
        );
        write(&p, "NightColor", "Active", Some("true")).unwrap();
        write(&p, "NightColor", "NightTemperature", Some("3000")).unwrap();
        write(&p, "NightColor", "Mode", None).unwrap();
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            "[Compositing]\nBackend=OpenGL\n\n[NightColor]\nActive=true\nNightTemperature=3000\n\n[Plugins]\nblurEnabled=true\n"
        );
        assert_eq!(
            read(&p, "NightColor", "NightTemperature").as_deref(),
            Some("3000")
        );
        assert_eq!(read(&p, "Plugins", "Active"), None);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn adds_the_group_if_missing() {
        let p = tmp("add", "[Compositing]\nBackend=OpenGL\n");
        write(&p, "NightColor", "Active", Some("true")).unwrap();
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            "[Compositing]\nBackend=OpenGL\n\n[NightColor]\nActive=true\n"
        );
        let _ = fs::remove_file(p);
    }
}
