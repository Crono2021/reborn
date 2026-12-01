//! NZB 1.1 (`http://www.newzbin.com/DTD/2003/nzb`) model, writer and parser.
//!
//! The parser is hardened for untrusted input (NZBs from indexers or manual
//! imports): size limit, element/segment count limits, no DTD internal
//! subsets, no custom entities (so no XXE or entity expansion), and
//! structural validation of every file and segment.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

pub const NZB_NAMESPACE: &str = "http://www.newzbin.com/DTD/2003/nzb";
/// Default maximum accepted NZB size (bytes).
pub const DEFAULT_MAX_NZB_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SEGMENTS_PER_FILE: usize = 2_000_000;
pub const MAX_FILES: usize = 100_000;

/// Where an NZB came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NzbProvenance {
    LocalGenerated,
    Indexer,
    ManualImport,
}

/// How much we trust that the NZB is complete and retrievable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NzbState {
    /// Some segments were never confirmed by the server.
    Partial,
    /// Every segment was confirmed when posted (or the NZB is structurally complete).
    Complete,
    /// Content was downloaded back and its hash matched.
    Verified,
    /// Articles are missing from the server.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// 1-based segment number.
    pub number: u32,
    /// Article size in bytes (encoded), as conventionally written in NZBs.
    pub bytes: u64,
    /// Message-ID without angle brackets.
    pub message_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NzbFile {
    pub poster: String,
    /// Unix timestamp (seconds).
    pub date: i64,
    pub subject: String,
    pub groups: Vec<String>,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Nzb {
    /// `<meta type="...">value</meta>` entries from `<head>`.
    pub meta: Vec<(String, String)>,
    pub files: Vec<NzbFile>,
}

#[derive(Debug, thiserror::Error)]
pub enum NzbError {
    #[error("NZB too large ({0} bytes)")]
    TooLarge(usize),
    #[error("XML error: {0}")]
    Xml(String),
    #[error("DTD internal subsets and custom entities are not allowed")]
    ForbiddenDtd,
    #[error("unknown entity '&{0};'")]
    UnknownEntity(String),
    #[error("invalid NZB structure: {0}")]
    Invalid(String),
}

impl From<quick_xml::Error> for NzbError {
    fn from(e: quick_xml::Error) -> Self {
        NzbError::Xml(e.to_string())
    }
}

fn invalid(msg: impl Into<String>) -> NzbError {
    NzbError::Invalid(msg.into())
}

/// Message-IDs: printable ASCII, no whitespace, no angle brackets, one `@`.
pub fn validate_message_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 250
        && id
            .bytes()
            .all(|b| (0x21..0x7f).contains(&b) && b != b'<' && b != b'>')
        && id.matches('@').count() == 1
        && !id.starts_with('@')
        && !id.ends_with('@')
}

/// Newsgroup names: `[a-z0-9+_.-]` components separated by dots.
pub fn validate_group(g: &str) -> bool {
    !g.is_empty()
        && g.len() <= 255
        && g.split('.').all(|c| {
            !c.is_empty()
                && c.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+-_".contains(&b))
        })
}

impl Nzb {
    /// Structural validation shared by the writer and the parser.
    pub fn validate(&self) -> Result<(), NzbError> {
        if self.files.is_empty() {
            return Err(invalid("no files"));
        }
        if self.files.len() > MAX_FILES {
            return Err(invalid("too many files"));
        }
        for (fi, f) in self.files.iter().enumerate() {
            if f.groups.is_empty() {
                return Err(invalid(format!("file {fi}: no groups")));
            }
            if let Some(g) = f.groups.iter().find(|g| !validate_group(g)) {
                return Err(invalid(format!("file {fi}: invalid group '{g}'")));
            }
            if f.segments.is_empty() {
                return Err(invalid(format!("file {fi}: no segments")));
            }
            if f.segments.len() > MAX_SEGMENTS_PER_FILE {
                return Err(invalid(format!("file {fi}: too many segments")));
            }
            let mut numbers: Vec<u32> = f.segments.iter().map(|s| s.number).collect();
            numbers.sort_unstable();
            for (i, n) in numbers.iter().enumerate() {
                if *n != i as u32 + 1 {
                    return Err(invalid(format!(
                        "file {fi}: segment numbers must be 1..{} without gaps or duplicates",
                        f.segments.len()
                    )));
                }
            }
            if let Some(s) = f
                .segments
                .iter()
                .find(|s| !validate_message_id(&s.message_id))
            {
                return Err(invalid(format!(
                    "file {fi}: invalid message-id in segment {}",
                    s.number
                )));
            }
            if f.subject.chars().any(|c| c.is_control()) || f.poster.chars().any(|c| c.is_control())
            {
                return Err(invalid(format!(
                    "file {fi}: control characters in subject/poster"
                )));
            }
        }
        Ok(())
    }

    /// Total article bytes of all segments.
    pub fn total_bytes(&self) -> u64 {
        self.files
            .iter()
            .flat_map(|f| &f.segments)
            .map(|s| s.bytes)
            .sum()
    }

    /// Serializes to NZB 1.1 XML. Validates first.
    pub fn to_xml(&self) -> Result<String, NzbError> {
        self.validate()?;
        let mut x = String::with_capacity(
            256 + self
                .files
                .iter()
                .map(|f| f.segments.len() * 96)
                .sum::<usize>(),
        );
        x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        x.push_str("<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" \"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n");
        let _ = writeln!(x, "<nzb xmlns=\"{NZB_NAMESPACE}\">");
        if !self.meta.is_empty() {
            x.push_str(" <head>\n");
            for (k, v) in &self.meta {
                let _ = writeln!(x, "  <meta type=\"{}\">{}</meta>", esc(k), esc(v));
            }
            x.push_str(" </head>\n");
        }
        for f in &self.files {
            let _ = writeln!(
                x,
                " <file poster=\"{}\" date=\"{}\" subject=\"{}\">",
                esc(&f.poster),
                f.date,
                esc(&f.subject)
            );
            x.push_str("  <groups>\n");
            for g in &f.groups {
                let _ = writeln!(x, "   <group>{}</group>", esc(g));
            }
            x.push_str("  </groups>\n  <segments>\n");
            let mut segs: Vec<&Segment> = f.segments.iter().collect();
            segs.sort_by_key(|s| s.number);
            for s in segs {
                let _ = writeln!(
                    x,
                    "   <segment bytes=\"{}\" number=\"{}\">{}</segment>",
                    s.bytes,
                    s.number,
                    esc(&s.message_id)
                );
            }
            x.push_str("  </segments>\n </file>\n");
        }
        x.push_str("</nzb>\n");
        Ok(x)
    }

    /// Parses untrusted NZB XML with the default size limit.
    pub fn parse(input: &[u8]) -> Result<Nzb, NzbError> {
        Self::parse_with_limit(input, DEFAULT_MAX_NZB_BYTES)
    }

    pub fn parse_with_limit(input: &[u8], max_bytes: usize) -> Result<Nzb, NzbError> {
        Self::parse_document(input, max_bytes, false).map(|(nzb, _)| nzb)
    }

    /// Parses indexer XML while repairing control characters in descriptive
    /// file headers. Article, group and structure validation remains strict.
    pub fn parse_indexer(input: &[u8]) -> Result<(Nzb, bool), NzbError> {
        Self::parse_document(input, DEFAULT_MAX_NZB_BYTES, true)
    }

    fn parse_document(
        input: &[u8],
        max_bytes: usize,
        repair_headers: bool,
    ) -> Result<(Nzb, bool), NzbError> {
        if input.len() > max_bytes {
            return Err(NzbError::TooLarge(input.len()));
        }
        let mut reader = Reader::from_reader(input);
        let cfg = reader.config_mut();
        cfg.expand_empty_elements = true;
        cfg.check_end_names = true;

        #[derive(PartialEq)]
        enum Ctx {
            None,
            Meta,
            Group,
            Segment,
        }

        let mut nzb = Nzb::default();
        let mut cur_file: Option<NzbFile> = None;
        let mut cur_seg: Option<(u32, u64)> = None;
        let mut cur_meta: Option<String> = None;
        let mut text = String::new();
        let mut ctx = Ctx::None;
        let mut saw_root = false;
        let mut buf = Vec::new();

        loop {
            match reader.read_event_into(&mut buf)? {
                Event::DocType(d) => {
                    let raw = d.xml10_content().into_owned();
                    if raw.contains('[') || raw.to_ascii_uppercase().contains("ENTITY") {
                        return Err(NzbError::ForbiddenDtd);
                    }
                }
                Event::Start(e) => {
                    let name = local_name(&e);
                    match name.as_str() {
                        "nzb" => saw_root = true,
                        "file" => {
                            if cur_file.is_some() {
                                return Err(invalid("nested <file>"));
                            }
                            if nzb.files.len() >= MAX_FILES {
                                return Err(invalid("too many files"));
                            }
                            cur_file = Some(NzbFile {
                                poster: attr(&e, "poster")?.unwrap_or_default(),
                                date: attr(&e, "date")?.and_then(|d| d.parse().ok()).unwrap_or(0),
                                subject: attr(&e, "subject")?.unwrap_or_default(),
                                groups: vec![],
                                segments: vec![],
                            });
                        }
                        "group" => {
                            ctx = Ctx::Group;
                            text.clear();
                        }
                        "segment" => {
                            let number = attr(&e, "number")?
                                .and_then(|v| v.parse().ok())
                                .ok_or_else(|| invalid("segment without valid number"))?;
                            let bytes =
                                attr(&e, "bytes")?.and_then(|v| v.parse().ok()).unwrap_or(0);
                            if let Some(f) = &cur_file
                                && f.segments.len() >= MAX_SEGMENTS_PER_FILE
                            {
                                return Err(invalid("too many segments"));
                            }
                            cur_seg = Some((number, bytes));
                            ctx = Ctx::Segment;
                            text.clear();
                        }
                        "meta" => {
                            cur_meta = Some(attr(&e, "type")?.unwrap_or_default());
                            ctx = Ctx::Meta;
                            text.clear();
                        }
                        _ => {}
                    }
                }
                Event::Text(t) => {
                    if ctx != Ctx::None {
                        text.push_str(&t.xml10_content());
                        if text.len() > 4096 {
                            return Err(invalid("element text too long"));
                        }
                    }
                }
                Event::GeneralRef(r) => {
                    if ctx != Ctx::None {
                        let name = r.xml10_content();
                        text.push(resolve_entity(&name)?);
                    }
                }
                Event::CData(c) => {
                    if ctx != Ctx::None {
                        text.push_str(&c.into_inner());
                    }
                }
                Event::End(e) => {
                    let name = e.local_name().as_ref().to_string();
                    match name.as_str() {
                        "group" => {
                            let f = cur_file
                                .as_mut()
                                .ok_or_else(|| invalid("<group> outside <file>"))?;
                            f.groups.push(text.trim().to_string());
                            ctx = Ctx::None;
                        }
                        "segment" => {
                            let f = cur_file
                                .as_mut()
                                .ok_or_else(|| invalid("<segment> outside <file>"))?;
                            let (number, bytes) =
                                cur_seg.take().ok_or_else(|| invalid("bad segment"))?;
                            let id = text.trim();
                            let id = id
                                .strip_prefix('<')
                                .and_then(|s| s.strip_suffix('>'))
                                .unwrap_or(id);
                            f.segments.push(Segment {
                                number,
                                bytes,
                                message_id: id.to_string(),
                            });
                            ctx = Ctx::None;
                        }
                        "meta" => {
                            if let Some(k) = cur_meta.take() {
                                nzb.meta.push((k, text.trim().to_string()));
                            }
                            ctx = Ctx::None;
                        }
                        "file" => {
                            nzb.files.push(
                                cur_file
                                    .take()
                                    .ok_or_else(|| invalid("unbalanced </file>"))?,
                            );
                        }
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
        if !saw_root {
            return Err(invalid("missing <nzb> root element"));
        }
        let mut repaired = false;
        if repair_headers {
            for file in &mut nzb.files {
                for field in [&mut file.subject, &mut file.poster] {
                    if field.chars().any(|c| c.is_control()) {
                        *field = repair_latin1_as_utf8(std::mem::take(field));
                        field.retain(|c| !c.is_control());
                        repaired = true;
                    }
                }
            }
        }
        nzb.validate()?;
        Ok((nzb, repaired))
    }
}

/// Reverses Latin-1 interpretations of UTF-8 while each step is valid and
/// consumes fewer bytes. This also handles repeated misinterpretation.
pub fn repair_latin1_as_utf8(mut text: String) -> String {
    while let Some(recovered) = text
        .chars()
        .map(|c| u8::try_from(u32::from(c)))
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|value| value.len() < text.len())
    {
        text = recovered;
    }
    text
}

pub fn published_file_name(subject: &str) -> &str {
    if let Some((_, rest)) = subject.split_once('"')
        && let Some((name, _)) = rest.split_once('"')
        && !name.trim().is_empty()
    {
        return name.trim();
    }
    let subject = subject.trim();
    let name = subject
        .split_once(" yEnc")
        .map_or(subject, |(name, _)| name);
    if let Some((prefix, rest)) = name.split_once("] ")
        && let Some((part, total)) = prefix.strip_prefix('[').and_then(|s| s.split_once('/'))
        && part.parse::<u32>().is_ok()
        && total.parse::<u32>().is_ok()
    {
        return rest.trim();
    }
    name.trim()
}

pub fn decode_indexer_xml(bytes: Vec<u8>) -> Result<String, NzbError> {
    // NZBIndex sometimes declares Latin-1 for UTF-8, including filenames
    // that were themselves decoded as Latin-1 before the XML was generated.
    let header = &bytes[..bytes.len().min(160)];
    let header = String::from_utf8_lossy(header).to_ascii_lowercase();
    if let Some(offset) = header
        .split("?>")
        .next()
        .filter(|header| header.starts_with("<?xml"))
        .and_then(|header| header.find("iso-8859-1"))
        && !bytes.is_ascii()
    {
        let mut xml: String = match String::from_utf8(bytes) {
            Ok(text) => repair_latin1_as_utf8(text),
            Err(error) => error.into_bytes().into_iter().map(char::from).collect(),
        };
        xml.replace_range(offset..offset + "iso-8859-1".len(), "utf-8");
        return Ok(xml);
    }
    String::from_utf8(bytes).map_err(|_| invalid("invalid NZB XML encoding"))
}

fn local_name(e: &BytesStart<'_>) -> String {
    e.local_name().as_ref().to_string()
}

fn attr(e: &BytesStart<'_>, key: &str) -> Result<Option<String>, NzbError> {
    for a in e.attributes() {
        let a = a.map_err(|err| NzbError::Xml(err.to_string()))?;
        if a.key.local_name().as_ref() == key {
            let v = a
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|err| match err {
                    quick_xml::Error::Escape(esc) => NzbError::UnknownEntity(esc.to_string()),
                    other => NzbError::Xml(other.to_string()),
                })?;
            if v.len() > 4096 {
                return Err(invalid("attribute too long"));
            }
            return Ok(Some(v.into_owned()));
        }
    }
    Ok(None)
}

/// Only the five predefined XML entities and numeric character references.
fn resolve_entity(name: &str) -> Result<char, NzbError> {
    Ok(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16)
            .ok()
            .and_then(char::from_u32)
            .ok_or_else(|| NzbError::UnknownEntity(n.to_string()))?,
        n if n.starts_with('#') => n[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .ok_or_else(|| NzbError::UnknownEntity(n.to_string()))?,
        other => return Err(NzbError::UnknownEntity(other.to_string())),
    })
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '&' => o.push_str("&amp;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if c.is_control() => {} // never valid in our fields
            c => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Nzb {
        Nzb {
            meta: vec![("title".into(), "Test & <demo>".into())],
            files: vec![NzbFile {
                poster: "reborn <poster@reborn.invalid>".into(),
                date: 1_700_000_000,
                subject: "[1/1] \"a \"quoted\" name.bin\" yEnc (1/2)".into(),
                groups: vec!["alt.binaries.test".into()],
                segments: vec![
                    Segment {
                        number: 2,
                        bytes: 500,
                        message_id: "b@x.invalid".into(),
                    },
                    Segment {
                        number: 1,
                        bytes: 700,
                        message_id: "a@x.invalid".into(),
                    },
                ],
            }],
        }
    }

    #[test]
    fn roundtrip() {
        let n = sample();
        let xml = n.to_xml().unwrap();
        assert!(xml.contains("<segment bytes=\"700\" number=\"1\">a@x.invalid</segment>"));
        let p = Nzb::parse(xml.as_bytes()).unwrap();
        assert_eq!(p.meta, n.meta);
        assert_eq!(p.files[0].subject, n.files[0].subject);
        assert_eq!(p.files[0].poster, n.files[0].poster);
        assert_eq!(p.files[0].segments.len(), 2);
        assert_eq!(p.files[0].segments[0].number, 1, "writer orders segments");
        assert_eq!(p.total_bytes(), 1200);
    }

    #[test]
    fn indexer_parser_repairs_escaped_header_characters() {
        let xml = r#"<nzb><file subject="&quot;ambiciÃ&#131;Â³n.mkv&quot;">
<groups><group>alt.test</group></groups><segments><segment bytes="123" number="1">article@mock.example</segment></segments>
</file></nzb>"#;
        assert!(Nzb::parse(xml.as_bytes()).is_err());
        let (nzb, repaired) = Nzb::parse_indexer(xml.as_bytes()).unwrap();
        assert!(repaired);
        assert_eq!(nzb.files[0].subject, "\"ambición.mkv\"");
        assert_eq!(nzb.files[0].segments[0].message_id, "article@mock.example");
        assert_eq!(Nzb::parse(nzb.to_xml().unwrap().as_bytes()).unwrap(), nzb);

        let invalid = xml.replace("article@mock.example", "invalid message");
        assert!(Nzb::parse_indexer(invalid.as_bytes()).is_err());
    }

    #[test]
    fn rejects_xxe_and_entity_expansion() {
        let xxe = br#"<?xml version="1.0"?>
<!DOCTYPE nzb [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="&xxe;" date="1" subject="s">
<groups><group>alt.test</group></groups><segments><segment bytes="1" number="1">a@b</segment></segments></file></nzb>"#;
        assert!(matches!(Nzb::parse(xxe), Err(NzbError::ForbiddenDtd)));

        let undeclared =
            br#"<nzb><file poster="p" date="1" subject="s"><groups><group>alt.test</group></groups>
<segments><segment bytes="1" number="1">a&foo;@b</segment></segments></file></nzb>"#;
        assert!(Nzb::parse(undeclared).is_err());
    }

    #[test]
    fn rejects_bad_structure() {
        let gap = br#"<nzb><file poster="p" date="1" subject="s"><groups><group>alt.test</group></groups>
<segments><segment bytes="1" number="1">a@b</segment><segment bytes="1" number="3">c@d</segment></segments></file></nzb>"#;
        assert!(matches!(Nzb::parse(gap), Err(NzbError::Invalid(_))));
        let badid =
            br#"<nzb><file poster="p" date="1" subject="s"><groups><group>alt.test</group></groups>
<segments><segment bytes="1" number="1">no at sign</segment></segments></file></nzb>"#;
        assert!(Nzb::parse(badid).is_err());
        let badgroup =
            br#"<nzb><file poster="p" date="1" subject="s"><groups><group>Alt Test</group></groups>
<segments><segment bytes="1" number="1">a@b</segment></segments></file></nzb>"#;
        assert!(Nzb::parse(badgroup).is_err());
        assert!(Nzb::parse(b"<notnzb/>").is_err());
        assert!(Nzb::parse(b"<nzb>").is_err());
    }

    #[test]
    fn size_limit() {
        let big = vec![b' '; 100];
        assert!(matches!(
            Nzb::parse_with_limit(&big, 10),
            Err(NzbError::TooLarge(100))
        ));
    }

    #[test]
    fn accepts_angle_bracket_ids_and_predefined_entities() {
        let x = br#"<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a &amp; b" date="5" subject="s &#65;"><groups><group>alt.binaries.test</group></groups>
<segments><segment bytes="9" number="1">&lt;part1@host&gt;</segment></segments></file></nzb>"#;
        let n = Nzb::parse(x).unwrap();
        assert_eq!(n.files[0].poster, "a & b");
        assert_eq!(n.files[0].subject, "s A");
        assert_eq!(n.files[0].segments[0].message_id, "part1@host");
    }
}
