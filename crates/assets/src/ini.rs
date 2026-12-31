//! Text INI reader for rules, maps, and theater tile-set tables.

use std::borrow::Cow;

const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_SECTIONS: usize = 8192;
const MAX_ENTRIES_TOTAL: usize = 200_000;
const MAX_LINE: usize = 64 * 1024;
const MAX_TILE_SETS: usize = 4096;

/// One theater tile-set block with a running global tile index base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSet {
    /// Terrain accepts surface damage such as craters.
    pub morphable: bool,
    /// Permits mineral spread on otherwise eligible ground.
    pub allow_tiberium: bool,
    pub first: usize,
    pub count: usize,
    pub file: String,
    pub name: String,
}

#[derive(Debug, Clone)]
struct Section {
    name: String,
    entries: Vec<(String, String)>,
}

/// Parsed INI document: ordered sections, case-insensitive lookup.
#[derive(Debug, Clone, Default)]
pub struct Ini {
    sections: Vec<Section>,
}

impl Ini {
    /// Project already parsed and merged sections without a text round trip.
    pub fn from_sections(
        sections: &std::collections::BTreeMap<String, Vec<(String, String)>>,
    ) -> Self {
        let mut result = Ini::default();
        result.sections.reserve(sections.len());
        for (name, entries) in sections {
            result.sections.push(Section {
                name: name.clone(),
                entries: entries.clone(),
            });
        }
        result
    }

    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_INPUT {
            return Err("ini input too large".into());
        }

        let text = decode_text(data);
        let mut ini = Ini {
            sections: Vec::new(),
        };
        let mut current: Option<usize> = None;
        let mut entry_total = 0usize;
        let mut numeric = NumericKeys::new(true);

        for raw_line in split_lines(&text) {
            if raw_line.len() > MAX_LINE {
                return Err("ini line too long".into());
            }
            let line = raw_line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                continue;
            }
            if is_full_line_comment(line) {
                continue;
            }

            let line = strip_section_trailing_comment(line);
            if let Some(name) = parse_section_header(line) {
                let name = unescape_token(name);
                if name.len() > MAX_LINE {
                    return Err("ini section name too long".into());
                }
                let index = ini.find_or_create_section(&name)?;
                numeric = NumericKeys::new(ini.sections[index].entries.is_empty());
                current = Some(index);
                continue;
            }

            let Some((key_raw, value_raw, has_eq)) = parse_key_line(line) else {
                continue;
            };
            let mut key = unescape_token(key_raw);
            let value = if has_eq {
                unescape_token(value_raw)
            } else {
                String::new()
            };

            let section_idx = match current {
                Some(idx) => idx,
                None => {
                    // Keys before any section go into an empty-named root section.
                    let idx = ini.find_or_create_section("")?;
                    current = Some(idx);
                    idx
                }
            };

            let is_array = key.len() >= 2 && key.ends_with("[]");
            if is_array {
                key.truncate(key.len() - 2);
            }
            let is_plus = !is_array && key.ends_with('+');
            if is_plus {
                key.pop();
            }
            if key.is_empty() {
                continue;
            }

            entry_total = entry_total
                .checked_add(1)
                .ok_or_else(|| "ini entry count overflow".to_string())?;
            if entry_total > MAX_ENTRIES_TOTAL {
                return Err("ini too many entries".into());
            }

            let section = &mut ini.sections[section_idx];
            if numeric.unseen(&key) || is_array {
                section.entries.push((key, value));
            } else if is_plus {
                match find_entry_index(&section.entries, &key) {
                    Some(idx) => {
                        let existing = &mut section.entries[idx].1;
                        if existing.is_empty() {
                            *existing = value;
                        } else {
                            existing.push(',');
                            existing.push_str(&value);
                        }
                    }
                    None => section.entries.push((key, value)),
                }
            } else {
                match find_entry_index(&section.entries, &key) {
                    Some(idx) => section.entries[idx].1 = value,
                    None => section.entries.push((key, value)),
                }
            }
        }

        Ok(ini)
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let sec = self.find_section(section)?;
        // Last matching key wins (covers overrides and repeated array keys).
        sec.entries
            .iter()
            .rev()
            .find(|(k, _)| eq_key(k, key))
            .map(|(_, v)| v.as_str())
    }

    /// Human-readable fields only. Use `get` for identifiers and references.
    /// Invalid text lets the caller fall back to a localized label.
    pub fn get_text(&self, section: &str, key: &str) -> Option<Cow<'_, str>> {
        let raw = self.get(section, key)?;
        let value = if raw.contains(is_byte_escape) {
            let mut bytes = Vec::with_capacity(raw.len());
            for ch in raw.chars() {
                if is_byte_escape(ch) {
                    bytes.push(ch as u8);
                } else {
                    bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
            }
            Cow::Owned(String::from_utf8(bytes).ok()?.trim().to_owned())
        } else {
            Cow::Borrowed(raw.trim())
        };
        (!value.is_empty()
            && !value.contains(char::is_control)
            && !value.contains(char::REPLACEMENT_CHARACTER))
        .then_some(value)
    }

    pub fn section(&self, name: &str) -> Option<&[(String, String)]> {
        self.find_section(name).map(|sec| sec.entries.as_slice())
    }

    /// Iterate once over sections and their ordered entries, without another name lookup.
    pub fn sections(&self) -> impl Iterator<Item = (&str, &[(String, String)])> {
        self.sections
            .iter()
            .map(|s| (s.name.as_str(), s.entries.as_slice()))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.sections.iter().map(|sec| sec.name.as_str())
    }

    pub fn merge(&mut self, other: &Self) {
        for other_sec in &other.sections {
            let idx = match self
                .sections
                .iter()
                .position(|sec| eq_key(&sec.name, &other_sec.name))
            {
                Some(idx) => idx,
                None => {
                    if self.sections.len() >= MAX_SECTIONS {
                        return;
                    }
                    self.sections.push(Section {
                        name: other_sec.name.clone(),
                        entries: Vec::new(),
                    });
                    self.sections.len() - 1
                }
            };
            let target = &mut self.sections[idx];
            for (key, value) in &other_sec.entries {
                match find_entry_index(&target.entries, key) {
                    Some(at) => target.entries[at].1 = value.clone(),
                    None => {
                        if target.entries.len() >= MAX_ENTRIES_TOTAL {
                            return;
                        }
                        target.entries.push((key.clone(), value.clone()));
                    }
                }
            }
        }
    }

    /// Read `[TileSet0000]`, `[TileSet0001]`, … in numeric order and accumulate tile indices.
    pub fn tile_sets(&self) -> Vec<TileSet> {
        let mut indexed: Vec<(u32, &Section)> = Vec::new();
        for sec in &self.sections {
            if let Some(n) = parse_tile_set_index(&sec.name) {
                indexed.push((n, sec));
            }
        }
        indexed.sort_by_key(|(n, _)| *n);

        let mut out = Vec::new();
        let mut next_first: usize = 0;
        for (_, sec) in indexed {
            if out.len() >= MAX_TILE_SETS {
                break;
            }
            let file = entry_get(sec, "FileName").unwrap_or("").to_string();
            let name = entry_get(sec, "SetName").unwrap_or("").to_string();
            let count = entry_get(sec, "TilesInSet")
                .and_then(parse_usize_saturating)
                .unwrap_or(0);
            let first = next_first;
            next_first = next_first.saturating_add(count);
            let enabled = |key| {
                entry_get(sec, key).is_some_and(|v| {
                    let v = v.trim();
                    v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
                })
            };
            out.push(TileSet {
                morphable: enabled("Morphable"),
                allow_tiberium: enabled("AllowTiberium"),
                first,
                count,
                file,
                name,
            });
        }
        out
    }

    fn find_section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|sec| eq_key(&sec.name, name))
    }

    fn find_or_create_section(&mut self, name: &str) -> Result<usize, String> {
        if let Some(idx) = self.sections.iter().position(|sec| eq_key(&sec.name, name)) {
            return Ok(idx);
        }
        if self.sections.len() >= MAX_SECTIONS {
            return Err("ini too many sections".into());
        }
        self.sections.push(Section {
            name: name.to_string(),
            entries: Vec::new(),
        });
        Ok(self.sections.len() - 1)
    }
}

// Reserve one scalar per non-ASCII byte. A literal character in this range
// is encoded as its UTF-8 bytes, so it cannot alias a malformed sequence.
fn is_byte_escape(ch: char) -> bool {
    ('\u{e080}'..='\u{e0ff}').contains(&ch)
}

fn escape_byte(byte: u8) -> char {
    debug_assert!(byte >= 0x80);
    char::from_u32(0xe000 + u32::from(byte)).unwrap()
}

fn decode_text(data: &[u8]) -> Cow<'_, str> {
    let bytes = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let mut out = String::new();
    let mut start = 0;
    // Only encode exceptional spans. An unrelated comment or another file's
    // encoding must never change how a reference matches its definition.
    // Legacy byte pairs can spell a C1 control or NBSP. Protect them from
    // CSV trimming and name sanitization, leaving UTF-8 layout spaces intact.
    for chunk in bytes.utf8_chunks() {
        let valid = chunk.valid();
        if !valid.is_ascii() {
            for (index, ch) in valid.char_indices() {
                if ('\u{80}'..='\u{a0}').contains(&ch) || is_byte_escape(ch) {
                    out.push_str(&valid[start..index]);
                    start = index + ch.len_utf8();
                    out.extend(
                        valid.as_bytes()[index..start]
                            .iter()
                            .copied()
                            .map(escape_byte),
                    );
                }
            }
        }
        if out.is_empty() && chunk.invalid().is_empty() {
            return Cow::Borrowed(valid);
        }
        out.push_str(&valid[start..]);
        out.extend(chunk.invalid().iter().copied().map(escape_byte));
        start = 0;
    }
    Cow::Owned(out)
}

fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(&['\r', '\n'][..])
        .filter(|line| !line.is_empty())
}

fn is_full_line_comment(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with(';') || trimmed.starts_with('#')
}

fn strip_section_trailing_comment(line: &str) -> &str {
    // `[Name] ; note` / `[Name] // note` / `[Name] # note` → `[Name]`
    if !line.trim_start().starts_with('[') {
        return line;
    }
    let Some(close) = line.find(']') else {
        return line;
    };
    let after = &line[close + 1..];
    let after_trim = after.trim_start();
    if after_trim.starts_with(';') || after_trim.starts_with('#') || after_trim.starts_with("//") {
        line[..close + 1].trim_end()
    } else {
        line
    }
}

fn parse_section_header(line: &str) -> Option<&str> {
    let line = line.trim();
    if !line.starts_with('[') || !line.ends_with(']') {
        return None;
    }
    Some(&line[1..line.len() - 1])
}

fn parse_key_line(line: &str) -> Option<(&str, &str, bool)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('[') {
        return None;
    }
    if let Some(eq) = line.find('=') {
        Some((&line[..eq], &line[eq + 1..], true))
    } else {
        Some((line, "", false))
    }
}

fn unescape_token(raw: &str) -> String {
    let value = raw.trim();
    if is_quoted(value) {
        return value[1..value.len() - 1].to_string();
    }

    let mut out = String::with_capacity(value.len());
    let mut escaped = false;
    for ch in value.chars() {
        if escaped {
            if ch == '\\' || ch == ';' || ch == '#' {
                out.push(ch);
            } else {
                out.push('\\');
                out.push(ch);
            }
            escaped = false;
        } else if ch == ';' {
            break;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    if escaped {
        out.push('\\');
    }
    out.trim().to_string()
}

fn is_quoted(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
}

fn eq_key(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn find_entry_index(entries: &[(String, String)], key: &str) -> Option<usize> {
    entries.iter().position(|(k, _)| eq_key(k, key))
}

/// Numbered pack sections can contain tens of thousands of consecutive rows.
/// Track every numeric key, including array entries, and bypass the duplicate
/// search only above that high-water mark. Reopened sections always search.
pub(crate) struct NumericKeys(u32);

impl NumericKeys {
    pub(crate) fn new(empty: bool) -> Self {
        Self(if empty { 0 } else { u32::MAX })
    }

    pub(crate) fn unseen(&mut self, key: &str) -> bool {
        let Ok(n) = key.parse::<u32>() else {
            return false;
        };
        if n <= self.0 {
            return false;
        }
        self.0 = n;
        true
    }
}

fn entry_get<'a>(sec: &'a Section, key: &str) -> Option<&'a str> {
    sec.entries
        .iter()
        .rev()
        .find(|(k, _)| eq_key(k, key))
        .map(|(_, v)| v.as_str())
}

fn parse_tile_set_index(name: &str) -> Option<u32> {
    let name = name.trim();
    if name.len() < 8 || !name.as_bytes()[..7].eq_ignore_ascii_case(b"TileSet") {
        return None;
    }
    let digits = &name[7..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok()
}

fn parse_usize_saturating(raw: &str) -> Option<usize> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let mut n: usize = 0;
    for b in raw.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n.saturating_mul(10).saturating_add(usize::from(b - b'0'));
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_sections_keep_duplicates_overrides_and_reopens_in_order() {
        let ini = Ini::parse(
            b"[A]\n0=a\n1=b\nMode=first\n4=c\n2=d\n4+=e\n2=f\n05=g\n5=h\n6[]=i\n6=j\n6[]=k\n7=l\nmode=last\n[B]\n8=m\n[a]\n7=n\n1=o\n",
        ).unwrap();
        assert_eq!(
            ini.section("a")
                .unwrap()
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>(),
            [
                ("0", "a"),
                ("1", "o"),
                ("Mode", "last"),
                ("4", "c,e"),
                ("2", "f"),
                ("05", "g"),
                ("5", "h"),
                ("6", "j"),
                ("6", "k"),
                ("7", "n")
            ]
        );
    }

    #[test]
    fn from_sections_preserves_order_and_supports_case_insensitive_lookup() {
        let mut map = std::collections::BTreeMap::new();
        map.insert(
            "alpha".to_string(),
            vec![
                ("Key".to_string(), "one".to_string()),
                ("b".to_string(), "two".to_string()),
            ],
        );
        map.insert(
            "beta".to_string(),
            vec![("c".to_string(), "three".to_string())],
        );

        let ini = Ini::from_sections(&map);

        assert_eq!(ini.names().collect::<Vec<_>>(), vec!["alpha", "beta"]);

        assert_eq!(ini.section("Alpha").unwrap(), map["alpha"]);
        assert_eq!(ini.get("alpha", "KEY"), Some("one"));
        assert_eq!(ini.get("ALPHA", "b"), Some("two"));
        assert_eq!(ini.get("beta", "C"), Some("three"));
        assert_eq!(ini.get("alpha", "missing"), None);
    }

    #[test]
    fn parses_sections_keys_comments_and_casefold() {
        let text = b"\
; header comment\n\
[General]\n\
Name=Alpha\n\
Empty=\n\
BareKey\n\
Name=Beta\n\
# hash comment\n\
[Other] ; trailing\n\
Value=1 ; inline\n\
[general]\n\
Extra=yes\n\
";
        let ini = Ini::parse(text).expect("parse");
        assert_eq!(ini.names().collect::<Vec<_>>(), vec!["General", "Other"]);
        assert_eq!(ini.get("GENERAL", "name"), Some("Beta"));
        assert_eq!(ini.get("General", "Empty"), Some(""));
        assert_eq!(ini.get("General", "BareKey"), Some(""));
        assert_eq!(ini.get("General", "Extra"), Some("yes"));
        assert_eq!(ini.get("Other", "Value"), Some("1"));
        let pairs = ini.section("general").expect("section");
        assert!(pairs.iter().any(|(k, v)| eq_key(k, "Extra") && v == "yes"));
    }

    #[test]
    fn plus_keys_arrays_bom_and_tile_sets() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"[List]\n\
Item+=a\n\
Item+=b\n\
Tags[]=one\n\
Tags[]=two\n\
[TileSet0001]\n\
;Morphable=true\nAllowTiberium=YES\nFileName=b.tem\n\
TilesInSet=2\n\
SetName=Second\n\
[TileSet0000]\n\
Morphable=true\nFileName=a.tem\n\
TilesInSet=3\n\
SetName=First\n\
",
        );
        let ini = Ini::parse(&bytes).expect("parse");
        assert_eq!(ini.get("List", "Item"), Some("a,b"));
        let list = ini.section("List").unwrap();
        let tags: Vec<_> = list
            .iter()
            .filter(|(k, _)| eq_key(k, "Tags"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(tags, vec!["one", "two"]);

        let sets = ini.tile_sets();
        assert_eq!(sets.len(), 2);
        assert_eq!(
            sets[0],
            TileSet {
                morphable: true,
                allow_tiberium: false,
                first: 0,
                count: 3,
                file: "a.tem".into(),
                name: "First".into(),
            }
        );
        assert_eq!(
            sets[1],
            TileSet {
                morphable: false,
                allow_tiberium: true,
                first: 3,
                count: 2,
                file: "b.tem".into(),
                name: "Second".into(),
            }
        );
    }

    #[test]
    fn merge_overrides_and_preserves_order() {
        let mut a = Ini::parse(b"[A]\nK=1\n[B]\nX=9\n").unwrap();
        let b = Ini::parse(b"[A]\nK=2\nN=3\n[C]\nZ=0\n").unwrap();
        a.merge(&b);
        assert_eq!(a.names().collect::<Vec<_>>(), vec!["A", "B", "C"]);
        assert_eq!(a.get("A", "K"), Some("2"));
        assert_eq!(a.get("A", "N"), Some("3"));
        assert_eq!(a.get("B", "X"), Some("9"));
        assert_eq!(a.get("C", "Z"), Some("0"));
    }

    #[test]
    fn truncated_empty_and_non_utf8_preserve_ascii() {
        assert!(Ini::parse(b"").unwrap().names().next().is_none());
        // Incomplete last line still yields the prior key; no panic.
        let ini = Ini::parse(b"[S]\nOk=1\nBroken").unwrap();
        assert_eq!(ini.get("S", "Ok"), Some("1"));
        assert_eq!(ini.get("S", "Broken"), Some(""));

        // Invalid UTF-8 trail after ASCII must not wipe the key/value ASCII.
        let mut data = b"[S]\nKey=".to_vec();
        data.extend_from_slice(&[0xE4, 0x00]); // truncated multi-byte then NUL-ish ascii area
        data.extend_from_slice(b"Tail\n");
        let ini = Ini::parse(&data).unwrap();
        let value = ini.get("S", "Key").expect("value");
        assert!(value.contains("Tail"), "ascii tail kept: {value:?}");
        assert!(ini.get("S", "Key").is_some());
    }

    #[test]
    fn legacy_identifiers_keep_distinct_keys_and_cross_section_references() {
        // Distinct GBK-encoded names become identical under lossy UTF-8.
        let ini = Ini::parse(
            b"[Triggers]\r\n\xd6\xd0\xce\xc4=first\r\n\xd6\xd0\xc8\xd5=second\r\n\
[Tags]\n1=\xd6\xd0\xce\xc4\n2=\xd6\xd0\xc8\xd5\n\
[\xd6\xd0\xce\xc4]\nValue=one\n[\xd6\xd0\xc8\xd5]\nValue=two\n",
        )
        .unwrap();

        let first = ini.get("Tags", "1").unwrap();
        let second = ini.get("Tags", "2").unwrap();
        assert_ne!(first, second);
        assert_eq!(ini.section("Triggers").unwrap().len(), 2);
        assert_eq!(ini.get("Triggers", first), Some("first"));
        assert_eq!(ini.get("Triggers", second), Some("second"));
        assert_eq!(ini.get(first, "Value"), Some("one"));
        assert_eq!(ini.get(second, "Value"), Some("two"));
    }

    #[test]
    fn legacy_identifier_bytes_are_not_unicode_whitespace() {
        // 0x85 and 0xA0 can be trailing bytes of a legacy multibyte name.
        // Their Latin-1 characters count as whitespace in Rust's str::trim,
        // which is also used by the scenario readers for IDs in CSV fields.
        let ini = Ini::parse(b"[Triggers]\n\x81\x85=first\n\x81\xa0=second\n[Tags]\n1=0,n,\x81\x85\n2=0,n,\x81\xa0\n").unwrap();
        let reference = |key| {
            ini.get("Tags", key)
                .unwrap()
                .rsplit(',')
                .next()
                .unwrap()
                .trim()
        };
        assert_ne!(reference("1"), reference("2"));
        assert_eq!(ini.get("Triggers", reference("1")), Some("first"));
        assert_eq!(ini.get("Triggers", reference("2")), Some("second"));
    }

    #[test]
    fn valid_utf8_identifiers_and_text_keep_their_unicode_values() {
        let text = "[触发器]\n启动=任务开始\n结束=任务完成\n";
        for bom in [false, true] {
            let mut bytes = if bom {
                vec![0xEF, 0xBB, 0xBF]
            } else {
                Vec::new()
            };
            bytes.extend_from_slice(text.as_bytes());
            let ini = Ini::parse(&bytes).unwrap();
            assert_eq!(ini.get("触发器", "启动"), Some("任务开始"));
            assert_eq!(ini.get("触发器", "结束"), Some("任务完成"));
        }
    }

    #[test]
    fn utf8_layout_spaces_do_not_hide_sections_or_numeric_values() {
        let ini = Ini::parse("　[S]\nStrength=　200　\n".as_bytes()).unwrap();
        assert_eq!(ini.get("S", "Strength"), Some("200"));
    }

    #[test]
    fn legacy_bytes_cannot_alias_valid_utf8_or_be_trimmed_in_references() {
        let ini = Ini::parse(
            b"[Ids]\n\x85=a\n\xa0=b\n\xc2\x85=c\n\xc2\xa0=d\n\xee\x82\x85=e\n\n\
              [Refs]\nList=\x85,\xa0,\xc2\x85,\xc2\xa0,\xee\x82\x85\n",
        )
        .unwrap();
        let ids = ini.get("Refs", "List").unwrap().split(',').map(str::trim);
        assert_eq!(ini.section("Ids").unwrap().len(), 5);
        for (id, expected) in ids.zip(["a", "b", "c", "d", "e"]) {
            assert_eq!(ini.get("Ids", id), Some(expected));
        }
    }

    #[test]
    fn text_fields_decode_only_valid_bytes_and_preserve_literal_escapes() {
        let ini = Ini::parse(
            b"[S]\nBad=\x85\nTruncated=\xe4\xb8\nLiteral=\xee\x82\x85\nSpace=A\xc2\xa0B\nPlain=Snow ;\x80\n",
        ).unwrap();
        assert_eq!(ini.get_text("S", "Bad"), None);
        assert_eq!(ini.get_text("S", "Truncated"), None);
        assert_eq!(ini.get_text("S", "Literal").as_deref(), Some("\u{e085}"));
        assert_eq!(ini.get_text("S", "Space").as_deref(), Some("A\u{a0}B"));
        assert!(matches!(
            ini.get_text("S", "Plain"),
            Some(Cow::Borrowed("Snow"))
        ));
    }

    #[test]
    fn rejects_oversized_input() {
        let huge = vec![b'A'; MAX_INPUT + 1];
        assert_eq!(Ini::parse(&huge).unwrap_err(), "ini input too large");
    }
}
