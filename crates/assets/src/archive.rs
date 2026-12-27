//! Per-match MIX index table: multiple mounts, ordered lookup, no payload retention.

use crate::mix;
use std::collections::HashMap;

/// Maximum accepted package length (and root span `base + total_len`).
const MAX_BYTES: usize = 1 << 30;

/// Absolute location of one named entry inside a mounted package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub source: u32,
    pub offset: usize,
    pub len: usize,
    pub archive: String,
}

#[derive(Debug)]
struct Mount {
    active: bool,
    source: u32,
    name: String,
    /// Filename hash → (root-absolute offset, length).
    by_id: HashMap<u32, (usize, usize)>,
}

/// Ordered multi-source archive index for one match.
#[derive(Debug, Default)]
pub struct Archive {
    /// Highest precedence first (earlier mount, or after [`Self::promote`]).
    mounts: Vec<Mount>,
}

impl Archive {
    /// Parse `prefix` as a MIX index and register it under `name`.
    ///
    /// `base` is the package start inside the root file; returned [`Location::offset`]
    /// values are root-absolute. Does not retain `prefix` or package bytes.
    /// On any error the existing table is left unchanged.
    pub fn mount(
        &mut self,
        source: u32,
        base: usize,
        name: &str,
        prefix: &[u8],
        total_len: usize,
    ) -> Result<usize, String> {
        if total_len > MAX_BYTES {
            return Err("archive exceeds size limit".into());
        }
        let span = base
            .checked_add(total_len)
            .ok_or_else(|| "archive base overflow".to_string())?;
        if span > MAX_BYTES {
            return Err("archive exceeds size limit".into());
        }
        if self.mounts.iter().any(|m| m.name == name) {
            return Err("archive name already mounted".into());
        }

        let entries = mix::parse_index(prefix, total_len)?;
        let count = entries.len();

        let mut by_id = HashMap::new();
        if count > 0 {
            by_id
                .try_reserve(count)
                .map_err(|_| "archive entry alloc failed".to_string())?;
        }
        for entry in entries {
            let offset = base
                .checked_add(entry.offset)
                .ok_or_else(|| "archive entry offset overflow".to_string())?;
            let end = offset
                .checked_add(entry.len)
                .ok_or_else(|| "archive entry length overflow".to_string())?;
            if end > span {
                return Err("archive entry out of range".into());
            }
            by_id.insert(entry.id, (offset, entry.len));
        }

        self.mounts.push(Mount {
            active: true,
            source,
            name: name.to_string(),
            by_id,
        });
        Ok(count)
    }

    /// First hit across mounts in priority order (filename hash, Westwood style).
    pub fn locate(&self, name: &str) -> Option<Location> {
        let (mount, offset, len) = self.find(mix::hash_filename(name))?;
        Some(Location {
            source: mount.source,
            offset,
            len,
            archive: mount.name.clone(),
        })
    }

    fn find(&self, id: u32) -> Option<(&Mount, usize, usize)> {
        self.mounts.iter().filter(|m| m.active).find_map(|mount| {
            let &(offset, len) = mount.by_id.get(&id)?;
            Some((mount, offset, len))
        })
    }

    /// Resolve a precomputed asset ID without allocating the owning archive name.
    pub fn region(&self, id: u32) -> Option<(u32, usize, usize)> {
        self.find(id)
            .map(|(m, offset, len)| (m.source, offset, len))
    }

    /// Keep an inactive archive indexed when switching between resource groups.
    pub fn set_active(&mut self, name: &str, active: bool) {
        if let Some(mount) = self.mounts.iter_mut().find(|m| m.name == name) {
            mount.active = active;
        }
    }

    /// Move already-mounted packages named in `names` to the front, in that order.
    /// Unknown or repeated names are skipped; relative order of the rest is kept.
    pub fn promote(&mut self, names: &[&str]) {
        let mut dest = 0;
        for &name in names {
            let Some(offset) = self.mounts[dest..]
                .iter()
                .position(|mounted| mounted.name == name)
            else {
                continue;
            };
            let index = dest + offset;
            if index != dest {
                self.mounts[dest..=index].rotate_right(1);
            }
            dest += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Minimal TD MIX (no RA flags) for synthetic mounts.
    fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, files.len() as u16);
        let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
        push_u32(&mut bytes, data_size);
        let mut rel = 0u32;
        for (name, payload) in files {
            push_u32(&mut bytes, mix::hash_filename(name));
            push_u32(&mut bytes, rel);
            push_u32(&mut bytes, payload.len() as u32);
            rel = rel.saturating_add(payload.len() as u32);
        }
        for (_, payload) in files {
            bytes.extend_from_slice(payload);
        }
        bytes
    }

    #[test]
    fn priority_first_mount_wins_until_promote() {
        let a = td_mix(&[("shared.bin", b"AAA")]);
        let b = td_mix(&[("shared.bin", b"BBB")]);
        let mut archive = Archive::default();
        assert_eq!(archive.mount(10, 0, "a.mix", &a, a.len()).unwrap(), 1);
        assert_eq!(archive.mount(20, 500, "b.mix", &b, b.len()).unwrap(), 1);

        let hit = archive.locate("shared.bin").expect("hit");
        assert_eq!(hit.source, 10);
        assert_eq!(hit.archive, "a.mix");
        assert_eq!(hit.len, 3);
        assert_eq!(hit.offset, 18);

        archive.promote(&["b.mix"]);
        let hit = archive.locate("shared.bin").expect("promoted");
        assert_eq!(hit.source, 20);
        assert_eq!(hit.archive, "b.mix");
        assert_eq!(hit.offset, 500 + 18);

        archive.promote(&["missing.mix", "a.mix", "a.mix"]);
        let hit = archive.locate("shared.bin").expect("a again");
        assert_eq!(hit.archive, "a.mix");
    }

    #[test]
    fn nested_mount_uses_root_absolute_offsets() {
        let inner = td_mix(&[("unit.ini", b"hello")]);
        let outer = td_mix(&[("inner.mix", inner.as_slice()), ("loose.txt", b"Z")]);
        let mut archive = Archive::default();
        assert_eq!(
            archive
                .mount(1, 0, "outer.mix", &outer, outer.len())
                .unwrap(),
            2
        );

        let nested = archive.locate("inner.mix").expect("nested pack");
        assert_eq!(nested.archive, "outer.mix");
        assert_eq!(nested.source, 1);
        assert_eq!(nested.len, inner.len());

        let count = archive
            .mount(1, nested.offset, "inner.mix", &inner, inner.len())
            .expect("mount nested");
        assert_eq!(count, 1);

        let file = archive.locate("unit.ini").expect("inner file");
        assert_eq!(file.source, 1);
        assert_eq!(file.archive, "inner.mix");
        assert_eq!(file.len, 5);
        assert_eq!(file.offset, nested.offset + 18);

        let loose = archive.locate("loose.txt").expect("outer file");
        assert_eq!(loose.archive, "outer.mix");
        assert_eq!(loose.offset, nested.offset + nested.len);
    }

    #[test]
    fn illegal_boundaries_leave_table_untouched() {
        let pack = td_mix(&[("ok.dat", b"1")]);
        let mut archive = Archive::default();
        assert_eq!(
            archive.mount(0, 0, "root.mix", &pack, pack.len()).unwrap(),
            1
        );

        assert_eq!(
            archive.mount(1, 0, "root.mix", &pack, pack.len()),
            Err("archive name already mounted".into())
        );
        assert_eq!(
            archive.mount(2, 0, "huge.mix", &[], MAX_BYTES + 1),
            Err("archive exceeds size limit".into())
        );
        assert_eq!(
            archive.mount(3, MAX_BYTES, "span.mix", &pack, pack.len()),
            Err("archive exceeds size limit".into())
        );
        assert_eq!(
            archive.mount(4, usize::MAX - 4, "wrap.mix", &[], 8),
            Err("archive base overflow".into())
        );

        let hit = archive.locate("ok.dat").expect("still present");
        assert_eq!(hit.archive, "root.mix");
        assert_eq!(hit.source, 0);
        assert_eq!(archive.locate("missing.dat"), None);
        archive.promote(&[]);
        assert_eq!(
            archive.locate("ok.dat").map(|l| l.archive),
            Some("root.mix".into())
        );
    }
}
