//! Folder templates and the names they produce.

use super::models::{ImportItem, ImportTemplates};
use crate::models::ImageType;
use unicode_normalization::UnicodeNormalization;

/// What a missing value is written as.
pub const UNKNOWN: &str = "Unknown";

/// Where a ticked frame of no known type goes: no template can claim it.
const UNTYPED_TEMPLATE: &str = "Unsorted/{camera}/{night}";

/// The longest folder name, in characters.
const MAX_SEGMENT_CHARS: usize = 100;
/// 100 characters can be 400 bytes, and Linux allows 255 bytes a name.
const MAX_SEGMENT_BYTES: usize = 240;
/// The longest file name every platform takes (bytes on Linux, UTF-16 units elsewhere, never more than the bytes).
const MAX_FILE_NAME_BYTES: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Target,
    Night,
    Filter,
    Camera,
    Exposure,
    Gain,
    Temp,
    Offset,
    Binning,
    Telescope,
    Type,
}

impl Token {
    const ALL: [(&'static str, Token); 11] = [
        ("target", Token::Target),
        ("night", Token::Night),
        ("filter", Token::Filter),
        ("camera", Token::Camera),
        ("exposure", Token::Exposure),
        ("gain", Token::Gain),
        ("temp", Token::Temp),
        ("offset", Token::Offset),
        ("binning", Token::Binning),
        ("telescope", Token::Telescope),
        ("type", Token::Type),
    ];

    /// The value for a frame, corrections in place of detected values.
    fn value(self, item: &ImportItem) -> Option<String> {
        let text = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        match self {
            Token::Target => text(item.effective_object()),
            Token::Night => item.night.map(|n| n.format("%Y-%m-%d").to_string()),
            Token::Filter => text(item.effective_filter()),
            Token::Camera => text(item.effective_instrume()),
            Token::Exposure => item.exptime.filter(|e| e.is_finite() && *e >= 0.0).map(|e| format!("{}s", exposure(e))),
            Token::Gain => item.gain.and_then(number),
            Token::Temp => item.set_temp.or(item.ccd_temp).and_then(temperature),
            Token::Offset => item.offset.and_then(number),
            Token::Binning => text(item.binning.as_deref()),
            Token::Telescope => text(item.telescop.as_deref()),
            Token::Type => item.effective_type().map(|t| type_name(t).to_string()),
        }
    }
}

fn type_name(t: &ImageType) -> &'static str {
    match t {
        ImageType::Light => "Light",
        ImageType::Dark => "Dark",
        ImageType::Flat => "Flat",
        ImageType::Bias => "Bias",
        ImageType::DarkFlat => "Dark flat",
        ImageType::MasterLight => "Master light",
        ImageType::MasterDark => "Master dark",
        ImageType::MasterFlat => "Master flat",
        ImageType::MasterBias => "Master bias",
        ImageType::MasterDarkFlat => "Master dark flat",
    }
}

/// `v` with at most `decimals` decimals and no trailing zeros.
fn trimmed(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
    if s == "-0" { "0".to_string() } else { s.to_string() }
}

fn number(v: f64) -> Option<String> {
    v.is_finite().then(|| trimmed(v, 3))
}

/// Headers written from a 32-bit float carry its noise (`1.3200000524520874`); a bias of 32 µs needs its decimals.
fn exposure(seconds: f64) -> String {
    trimmed(seconds, if seconds >= 1.0 { 3 } else { 6 })
}

fn temperature(v: f64) -> Option<String> {
    v.is_finite().then(|| format!("{}C", v.round() as i64))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Token(Token),
}

/// A parsed folder template: one list of pieces per folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template(Vec<Vec<Piece>>);

impl Template {
    pub fn parse(text: &str) -> Result<Self, String> {
        let refuse = |why: String| Err(format!("Folder template \"{text}\": {why}"));
        if text.trim().is_empty() {
            return refuse("it is empty".into());
        }
        let drive = matches!(text.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
        if text.starts_with('/') || text.starts_with('\\') || drive {
            return refuse("it must be relative to the library folder".into());
        }
        if text.contains('\\') {
            return refuse("use / between folders, not \\".into());
        }
        let mut segments = Vec::new();
        for segment in text.split('/') {
            let trimmed = segment.trim();
            if trimmed.is_empty() {
                return refuse("it has an empty folder name".into());
            }
            if trimmed.chars().all(|c| c == '.' || c == ' ') {
                return refuse(format!("\"{trimmed}\" is not a folder name"));
            }
            match parse_segment(segment) {
                Ok(pieces) => segments.push(pieces),
                Err(why) => return refuse(why),
            }
        }
        Ok(Self(segments))
    }

    /// The folder names for a frame, outermost first, each safe on every platform.
    pub fn render(&self, item: &ImportItem) -> Vec<String> {
        self.0
            .iter()
            .map(|pieces| {
                let text: String = pieces
                    .iter()
                    .map(|p| match p {
                        Piece::Text(t) => t.clone(),
                        Piece::Token(t) => t.value(item).unwrap_or_else(|| UNKNOWN.to_string()),
                    })
                    .collect();
                safe_segment(&text)
            })
            .collect()
    }
}

fn parse_segment(segment: &str) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    let mut rest = segment;
    while let Some(open) = rest.find(['{', '}']) {
        if rest[open..].starts_with('}') {
            return Err("a } has no {".into());
        }
        if open > 0 {
            pieces.push(Piece::Text(rest[..open].to_string()));
        }
        let after = &rest[open + 1..];
        let close = after.find('}').ok_or_else(|| format!("\"{}\" has no }}", &rest[open..]))?;
        let name = &after[..close];
        let token = Token::ALL.iter().find(|(n, _)| *n == name).map(|(_, t)| *t);
        pieces.push(Piece::Token(token.ok_or_else(|| format!("{{{name}}} is not a known token"))?));
        rest = &after[close + 1..];
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_string()));
    }
    Ok(pieces)
}

/// The templates of a run, parsed.
pub struct TemplateSet {
    light: Template,
    flat: Template,
    dark_flat: Template,
    dark: Template,
    bias: Template,
    master: Template,
    untyped: Template,
}

impl TemplateSet {
    /// The error names the template at fault.
    pub fn parse(t: &ImportTemplates) -> Result<Self, String> {
        Ok(Self {
            light: Template::parse(&t.light)?,
            flat: Template::parse(&t.flat)?,
            dark_flat: Template::parse(&t.dark_flat)?,
            dark: Template::parse(&t.dark)?,
            bias: Template::parse(&t.bias)?,
            master: Template::parse(&t.master)?,
            untyped: Template::parse(UNTYPED_TEMPLATE)?,
        })
    }

    /// The folder names a frame goes under.
    pub fn folders(&self, item: &ImportItem) -> Vec<String> {
        let template = match item.effective_type() {
            None => &self.untyped,
            Some(t) if t.is_master() => &self.master,
            Some(ImageType::Flat) => &self.flat,
            Some(ImageType::DarkFlat) => &self.dark_flat,
            Some(ImageType::Dark) => &self.dark,
            Some(ImageType::Bias) => &self.bias,
            Some(_) => &self.light,
        };
        template.render(item)
    }
}

/// Characters some file system refuses.
fn is_illegal(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()
}

/// Windows device names, with or without an extension.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        s => {
            let mut chars = s.chars();
            let port: String = chars.by_ref().take(3).collect();
            (port == "COM" || port == "LPT")
                && matches!((chars.next(), chars.next()), (Some('1'..='9' | '¹' | '²' | '³'), None))
        }
    }
}

fn trim_end(s: &str) -> &str {
    s.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
}

/// Cut to the limits, never inside a character.
fn cut(s: &str, max_chars: usize, max_bytes: usize) -> &str {
    let end = s
        .char_indices()
        .enumerate()
        .find(|(n, (at, c))| *n >= max_chars || at + c.len_utf8() > max_bytes)
        .map_or(s.len(), |(_, (at, _))| at);
    &s[..end]
}

/// A folder name legal on Windows, macOS and Linux.
pub fn safe_segment(name: &str) -> String {
    safe_name(name, MAX_SEGMENT_CHARS, MAX_SEGMENT_BYTES)
}

fn safe_name(name: &str, max_chars: usize, max_bytes: usize) -> String {
    let clean: String = name.nfc().map(|c| if is_illegal(c) { '_' } else { c }).collect();
    let mut out = trim_end(cut(trim_end(clean.trim_start()), max_chars, max_bytes)).to_string();
    if out.is_empty() {
        return UNKNOWN.to_string();
    }
    if is_reserved(&out) {
        // `CON.old` is the device too: the mark goes on the part before the dot.
        let at = out.find('.').unwrap_or(out.len());
        out.insert(at, '_');
        out.truncate(cut(&out, max_chars, max_bytes).len());
    }
    out
}

/// A file name as written when every platform takes it, else made safe like a folder name with its extension kept.
pub fn safe_file_name(name: &str) -> String {
    let legal = !name.chars().any(is_illegal)
        && trim_end(name) == name
        && !is_reserved(name)
        && name.len() <= MAX_FILE_NAME_BYTES;
    if legal {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    let ext = ext.trim();
    let stem = safe_name(stem, MAX_SEGMENT_CHARS.saturating_sub(ext.len() + 1), MAX_SEGMENT_BYTES - ext.len() - 1);
    if ext.is_empty() { stem } else { format!("{stem}.{ext}") }
}

/// `L_001.fits` → (`L_001`, `fits`). Frame files always have one of the four frame extensions.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (name, ""),
    }
}

/// The name of the `n`th file wanting this name: `L_001.fits`, `L_001_2.fits`, … A name already as long as a name can be
/// gives up its last characters for the number.
pub fn numbered(name: &str, n: usize) -> String {
    if n < 2 {
        return name.to_string();
    }
    let (stem, end) = match split_extension(name) {
        (stem, "") => (stem, format!("_{n}")),
        (stem, ext) => (stem, format!("_{n}.{ext}")),
    };
    format!("{}{end}", cut(stem, usize::MAX, MAX_FILE_NAME_BYTES.saturating_sub(end.len())))
}

/// The spelling names are compared by: case and Unicode form do not tell two names apart, on any platform.
pub fn fold(name: &str) -> String {
    name.nfc().flat_map(char::to_lowercase).nfc().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::test_support::item;

    fn folders(item: &ImportItem) -> String {
        TemplateSet::parse(&ImportTemplates::default()).unwrap().folders(item).join("/")
    }

    fn frame(t: ImageType) -> ImportItem {
        let mut i = item("x.fits");
        i.image_type = Some(t);
        i.object = Some("M31".into());
        i.filter = Some("Ha".into());
        i.instrume = Some("ASI2600MM".into());
        i.exptime = Some(300.0);
        i.gain = Some(100.0);
        i.ccd_temp = Some(-9.8);
        i.set_temp = Some(-10.0);
        i.night = "2026-12-12".parse().ok();
        i
    }

    /// The example column of the plan's template table.
    #[test]
    fn every_default_gives_the_plans_example() {
        for (t, expected) in [
            (ImageType::Light, "Lights/M31/2026-12-12/Ha"),
            (ImageType::Flat, "Flats/ASI2600MM/2026-12-12/Ha"),
            (ImageType::DarkFlat, "Dark flats/ASI2600MM/2026-12-12"),
            (ImageType::Dark, "Darks/ASI2600MM/300s_gain100_-10C"),
            (ImageType::Bias, "Bias/ASI2600MM/gain100"),
            (ImageType::MasterDark, "Masters/ASI2600MM"),
            (ImageType::MasterFlat, "Masters/ASI2600MM"),
            (ImageType::MasterBias, "Masters/ASI2600MM"),
            (ImageType::MasterDarkFlat, "Masters/ASI2600MM"),
            (ImageType::MasterLight, "Masters/ASI2600MM"),
        ] {
            assert_eq!(folders(&frame(t)), expected);
        }
    }

    #[test]
    fn missing_values_are_unknown_and_an_untyped_frame_has_its_own_folder() {
        let mut i = item("x.fits");
        assert_eq!(folders(&i), "Unsorted/Unknown/Unknown");
        i.image_type = Some(ImageType::Light);
        assert_eq!(folders(&i), "Lights/Unknown/Unknown/Unknown");
        i.object = Some("  ".into());
        assert_eq!(folders(&i), "Lights/Unknown/Unknown/Unknown");
        i.image_type = Some(ImageType::Dark);
        assert_eq!(folders(&i), "Darks/Unknown/Unknown_gainUnknown_Unknown");
    }

    #[test]
    fn corrections_are_used_in_place_of_detected_values() {
        let mut i = frame(ImageType::Dark);
        i.edit_type = Some(ImageType::Light);
        i.edit_object = Some("M33".into());
        i.edit_filter = Some("OIII".into());
        assert_eq!(folders(&i), "Lights/M33/2026-12-12/OIII");
        i.edit_type = Some(ImageType::Flat);
        i.edit_instrume = Some("QHY600".into());
        assert_eq!(folders(&i), "Flats/QHY600/2026-12-12/OIII");
    }

    #[test]
    fn numbers_as_folder_names() {
        for (v, expected) in [
            (300.0, "300"), (0.5, "0.5"), (1.3200000524520874, "1.32"), (0.10000000149011612, "0.1"), (0.000032, "0.000032"),
            (0.0, "0"), (100.0, "100"), (59.9996, "60"),
        ] {
            assert_eq!(exposure(v), expected);
        }
        let temp = |set: Option<f64>, ccd: Option<f64>| {
            let mut i = item("x.fits");
            (i.set_temp, i.ccd_temp) = (set, ccd);
            Token::Temp.value(&i)
        };
        assert_eq!(temp(Some(-10.0), Some(-9.2)).as_deref(), Some("-10C"));
        assert_eq!(temp(None, Some(-9.8)).as_deref(), Some("-10C"));
        assert_eq!(temp(None, Some(-0.3)).as_deref(), Some("0C"));
        assert_eq!(temp(Some(-0.0), None).as_deref(), Some("0C"));
        assert_eq!(temp(None, None), None);
        assert_eq!(number(-0.0).as_deref(), Some("0"));
        assert_eq!(number(12.5).as_deref(), Some("12.5"));
    }

    #[test]
    fn every_token_renders() {
        let mut i = frame(ImageType::DarkFlat);
        i.offset = Some(50.0);
        i.binning = Some("2x2".into());
        i.telescop = Some("RC8".into());
        let t = Template::parse(
            "{type}/{telescope} {binning}/{offset}-{gain}/{target}{night}{filter}{camera}{exposure}{temp}",
        )
        .unwrap();
        assert_eq!(t.render(&i).join("/"), "Dark flat/RC8 2x2/50-100/M312026-12-12HaASI2600MM300s-10C");
    }

    #[test]
    fn names_are_made_safe() {
        for (name, expected) in [
            ("M42/M43", "M42_M43"),
            ("M42\\NGC 1977", "M42_NGC 1977"),
            ("a<b>c:d\"e|f?g*h", "a_b_c_d_e_f_g_h"),
            ("tab\there", "tab_here"),
            ("CON", "CON_"),
            ("con", "con_"),
            ("nul.old", "nul_.old"),
            ("COM1", "COM1_"),
            ("lpt9", "lpt9_"),
            ("COM10", "COM10"),
            ("Comet", "Comet"),
            ("Sh2-101.", "Sh2-101"),
            ("Sh2-101 . . ", "Sh2-101"),
            ("..", "Unknown"),
            ("../../etc", ".._.._etc"),
            ("🌌 Andromeda", "🌌 Andromeda"),
            ("Cafe\u{301}", "Caf\u{e9}"),
        ] {
            assert_eq!(safe_segment(name), expected, "{name:?}");
        }
        assert_eq!(safe_segment(&"x".repeat(300)), "x".repeat(100));
        assert_eq!(safe_segment(&format!("{}. tail", "x".repeat(99))), "x".repeat(99));
        // 300 emoji: under both limits, never cut inside a character.
        let emoji = safe_segment(&"🌌".repeat(300));
        assert_eq!(emoji, "🌌".repeat(60));
        // A slash in OBJECT never makes a folder.
        let mut i = frame(ImageType::Light);
        i.object = Some("M42/M43".into());
        assert_eq!(folders(&i), "Lights/M42_M43/2026-12-12/Ha");
    }

    #[test]
    fn file_names_stay_as_written_unless_illegal_somewhere() {
        let long = format!("{}.fits", "L".repeat(180));
        for name in ["Light_M31_0001.fits", "it's fine, [really].xisf", "Cafe\u{301}.fit", ".hidden.fits", long.as_str()] {
            assert_eq!(safe_file_name(name), name);
        }
        assert_eq!(safe_file_name("L 22:10:05.fits"), "L 22_10_05.fits");
        assert_eq!(safe_file_name("con.fits"), "con_.fits");
        assert_eq!(safe_file_name("L?.fits"), "L_.fits");
        let cut = safe_file_name(&format!("{}.fits", "L".repeat(400)));
        assert_eq!(cut, format!("{}.fits", "L".repeat(95)));
    }

    #[test]
    fn bad_templates_are_refused_by_name() {
        for (text, says) in [
            ("", "empty"),
            ("  ", "empty"),
            ("Lights/{object}", "{object}"),
            ("Lights/{Target}", "{Target}"),
            ("Lights/{target", "{target"),
            ("Lights/target}", "}"),
            ("../Lights", ".."),
            ("Lights/../{target}", ".."),
            ("Lights/./x", "\".\""),
            ("/Lights", "relative"),
            ("\\\\server\\x", "relative"),
            ("C:/Lights", "relative"),
            ("d:Lights", "relative"),
            ("Lights\\{target}", "use /"),
            ("Lights//{target}", "empty folder"),
            ("Lights/", "empty folder"),
        ] {
            let err = Template::parse(text).unwrap_err();
            assert!(err.contains(says), "{text:?}: {err}");
            assert!(err.contains(text), "{text:?}: {err}");
        }
    }

    #[test]
    fn suffixes_and_folding() {
        assert_eq!(numbered("L_001.fits", 1), "L_001.fits");
        assert_eq!(numbered("L_001.fits", 2), "L_001_2.fits");
        assert_eq!(numbered("a.b.xisf", 3), "a.b_3.xisf");
        // 255 bytes is the limit, and a character is never cut in two.
        let long = format!("{}.fits", "é".repeat(125));
        assert_eq!(long.len(), 255);
        assert_eq!(numbered(&long, 12), format!("{}_12.fits", "é".repeat(123)));
        assert_eq!(fold("Cafe\u{301} HA"), fold("CAF\u{c9} ha"));
        assert_ne!(fold("M31"), fold("M33"));
    }
}
