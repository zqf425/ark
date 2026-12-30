//! Only extract ordinary files and directories. No ZIP-provided metadata is
//! applied to disk, and declared lengths never replace actual read limits.
use super::{install_copy, invalid};
use ark_common::Result;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

const MAX_ARCHIVE: usize = 16 * 1024 * 1024;
const MAX_CONTENT: u64 = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;

pub(super) fn safe_component(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.ends_with([' ', '.'])
        || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "NUL" | "PRN" | "AUX" | "CON" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|d| {
            matches!(
                d,
                "0" | "1"
                    | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
}

fn valid_path(name: &str) -> bool {
    name.len() <= 512
        && name.split('/').count() <= 24
        && name.split('/').all(safe_component)
        && !install_copy::reserved(Path::new(name))
}

fn short(data: &[u8], offset: usize) -> usize {
    u16::from_le_bytes([data[offset], data[offset + 1]]) as usize
}

// zip-rs indexes by name and can coalesce duplicate records. Bound and count
// the original central directory before constructing its in-memory index.
// ZIP64 and split archives are unnecessary for these small packages.
fn count_entries(bytes: &[u8]) -> Result<usize> {
    if !(22..=MAX_ARCHIVE).contains(&bytes.len()) {
        return Err(invalid());
    }
    let end = bytes
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(invalid)?;
    let tail = &bytes[end..];
    if tail.len() < 22 || tail.len() != 22 + short(tail, 20) || tail[4..8] != [0; 4] {
        return Err(invalid());
    }
    let count = short(tail, 10);
    if !(1..=MAX_ENTRIES).contains(&count) || short(tail, 8) != count {
        return Err(invalid());
    }
    let size = u32::from_le_bytes(tail[12..16].try_into().unwrap()) as usize;
    let mut start = u32::from_le_bytes(tail[16..20].try_into().unwrap()) as usize;
    if start.checked_add(size) != Some(end) {
        return Err(invalid());
    }
    for _ in 0..count {
        let header = bytes.get(start..start + 46).ok_or_else(invalid)?;
        if &header[..4] != b"PK\x01\x02" || short(header, 38) & 0x400 != 0 {
            return Err(invalid());
        }
        start += 46 + short(header, 28) + short(header, 30) + short(header, 32);
    }
    if start != end {
        return Err(invalid());
    }
    Ok(count)
}

fn matches_local(bytes: &[u8], offset: u64, name: &[u8]) -> bool {
    let Ok(start) = usize::try_from(offset) else {
        return false;
    };
    let Some(data) = bytes.get(start..) else {
        return false;
    };
    data.len() >= 30
        && &data[..4] == b"PK\x03\x04"
        && short(data, 26) == name.len()
        && data.get(30..30 + name.len()) == Some(name)
}

/// Validate ZIP bytes and create a new plugin directory under private staging.
/// Returns Result<()> only after all file CRCs and size budgets are checked.
pub(super) fn extract(bytes: &[u8], root: &Path) -> Result<()> {
    let count = count_entries(bytes)?;
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    if archive.len() != count || archive.offset() != 0 {
        return Err(invalid());
    }
    let mut names = BTreeSet::new();
    let mut remaining = MAX_CONTENT;
    let mut manifest = false;
    fs::create_dir(root)?;
    for i in 0..count {
        let mut file = archive.by_index(i).map_err(|_| invalid())?;
        let raw = file.name_raw();
        let name = file.name().strip_suffix('/').unwrap_or(file.name());
        let directory = file.name().ends_with('/');
        let kind = file.unix_mode().unwrap_or_default() & 0o170000;
        if file.encrypted()
            || file.name().as_bytes() != raw
            || !matches_local(bytes, file.header_start(), raw)
            || !valid_path(name)
            || !names.insert(name.to_lowercase())
            || (kind != 0 && kind != if directory { 0o040000 } else { 0o100000 })
            || file.size() > remaining
        {
            return Err(invalid());
        }
        let path = root.join(name);
        if directory {
            if file.size() != 0 || file.read(&mut [0]).map_err(|_| invalid())? != 0 {
                return Err(invalid());
            }
            fs::create_dir_all(path)?;
            continue;
        }
        manifest |= name == "plugin.json";
        fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
        let mut output = File::create_new(path)?;
        let expected = file.size();
        let actual = io::copy(&mut file.take(expected + 1), &mut output).map_err(|_| invalid())?;
        if actual != expected {
            return Err(invalid());
        }
        remaining -= actual;
    }
    if !manifest {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
