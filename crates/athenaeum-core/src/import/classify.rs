//! What the file and folder names say about a frame's type, held against its header.
//!
//! The rule is lopsided on purpose: a needless question costs one click, a wrong type accepted in silence puts the
//! frame in the wrong folder and the wrong calibration set.

use super::models::ImportReviewReason;
use crate::models::ImageType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Light,
    Dark,
    Flat,
    Bias,
    DarkFlat,
}

/// A type as a name states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Named {
    base: Base,
    master: bool,
}

impl Named {
    fn image_type(self) -> ImageType {
        match (self.base, self.master) {
            (Base::Light, false) => ImageType::Light,
            (Base::Dark, false) => ImageType::Dark,
            (Base::Flat, false) => ImageType::Flat,
            (Base::Bias, false) => ImageType::Bias,
            (Base::DarkFlat, false) => ImageType::DarkFlat,
            (Base::Light, true) => ImageType::MasterLight,
            (Base::Dark, true) => ImageType::MasterDark,
            (Base::Flat, true) => ImageType::MasterFlat,
            (Base::Bias, true) => ImageType::MasterBias,
            (Base::DarkFlat, true) => ImageType::MasterDarkFlat,
        }
    }
}

fn base_of(t: &ImageType) -> Base {
    match t {
        ImageType::Light | ImageType::MasterLight => Base::Light,
        ImageType::Dark | ImageType::MasterDark => Base::Dark,
        ImageType::Flat | ImageType::MasterFlat => Base::Flat,
        ImageType::Bias | ImageType::MasterBias => Base::Bias,
        ImageType::DarkFlat | ImageType::MasterDarkFlat => Base::DarkFlat,
    }
}

/// What the names add to the header's type.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// The names' type, when they are the reason to ask.
    pub suggested: Option<ImageType>,
    /// `NoType` or `TypeConflict`; `None` accepts the header.
    pub reason: Option<ImportReviewReason>,
}

/// Hold the header's type against the names. `folders` runs from the file's own folder outward, the source folder last.
pub fn classify(header: Option<&ImageType>, object: Option<&str>, file_stem: &str, folders: &[&str]) -> Verdict {
    let named = named_type(object, file_stem, folders);
    let suggested = named.map(Named::image_type);
    let Some(header) = header else {
        return Verdict { suggested, reason: Some(ImportReviewReason::NoType) };
    };
    match named {
        // A header that says "Dark" on a file called "masterDark" (Siril and others keep the subs' IMAGETYP) is asked
        // about: taken at its word, a master would be filed and matched as one more raw dark.
        Some(n) if n.base != base_of(header) || (n.master && !header.is_master()) => {
            Verdict { suggested, reason: Some(ImportReviewReason::TypeConflict) }
        }
        _ => Verdict { suggested: None, reason: None },
    }
}

fn named_type(object: Option<&str>, file_stem: &str, folders: &[&str]) -> Option<Named> {
    let target = object.map(target_words).unwrap_or_default();
    let named: Vec<Option<Named>> = std::iter::once(component_type(file_stem, &target, false))
        .chain(folders.iter().map(|f| component_type(f, &target, true)))
        .collect();
    let first = named.iter().position(Option::is_some)?;
    let mut winner = named[first]?;
    // ASIAIR has no dark-flat type: it writes `Dark_1.0s_…` with IMAGETYP Dark, and only a folder further out tells
    // ("Dark flats/Dark_1.0s_…", "Flats/Darks/Dark_1.0s_…"). The nearest name alone would agree with the header.
    if !winner.master && matches!(winner.base, Base::Dark | Base::Flat) {
        let is_dark_flat = named[first + 1..].iter().flatten().any(|outer| {
            outer.base == Base::DarkFlat || (winner.base == Base::Dark && outer.base == Base::Flat)
        });
        if is_dark_flat {
            winner.base = Base::DarkFlat;
        }
    }
    Some(winner)
}

struct Word {
    text: String,
    /// Follows the previous word with nothing but a space, `_`, `-` or `.` between them.
    joined: bool,
}

/// Runs of letters, also split where a lower-case letter meets an upper-case one; lower-cased.
fn words(text: &str) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    let mut current = String::new();
    let mut joined = true;
    let mut next_joined = true;
    let mut previous_lower = false;
    for c in text.chars() {
        if c.is_alphabetic() {
            if previous_lower && c.is_uppercase() && !current.is_empty() {
                out.push(Word { text: std::mem::take(&mut current), joined });
                next_joined = true;
            }
            if current.is_empty() {
                joined = next_joined;
            }
            current.extend(c.to_lowercase());
            previous_lower = c.is_lowercase();
        } else {
            if !current.is_empty() {
                out.push(Word { text: std::mem::take(&mut current), joined });
                next_joined = true;
            }
            next_joined &= matches!(c, ' ' | '_' | '-' | '.');
            previous_lower = false;
        }
    }
    if !current.is_empty() {
        out.push(Word { text: current, joined });
    }
    out
}

/// A word that names a type: base, master form, plural.
fn type_word(word: &str) -> Option<(Base, bool, bool)> {
    if word == "superbias" {
        return Some((Base::Bias, true, false));
    }
    let (rest, master) = match word.strip_prefix("master") {
        Some(rest) => (rest, true),
        None => (word, false),
    };
    let (base, plural) = match rest {
        "light" | "lightframe" => (Base::Light, false),
        "lights" | "lightframes" => (Base::Light, true),
        "dark" | "darkframe" => (Base::Dark, false),
        "darks" | "darkframes" => (Base::Dark, true),
        "flat" | "flatframe" | "flatfield" | "skyflat" | "domeflat" => (Base::Flat, false),
        "flats" | "flatframes" | "flatfields" | "skyflats" | "domeflats" => (Base::Flat, true),
        "bias" | "biasframe" => (Base::Bias, false),
        "biases" | "biasframes" => (Base::Bias, true),
        "darkflat" | "flatdark" => (Base::DarkFlat, false),
        "darkflats" | "flatdarks" => (Base::DarkFlat, true),
        _ => return None,
    };
    Some((base, master, plural))
}

/// The words of `OBJECT` to take out of the names, so "Dark Shark Nebula" is not a dark. Empty when the value is only
/// type words: capture software writes `OBJECT = 'Dark'` on darks, and there the name is evidence.
fn target_words(object: &str) -> Vec<String> {
    let words: Vec<String> = words(object).into_iter().map(|w| w.text).collect();
    if words.iter().all(|w| type_word(w).is_some() || matches!(w.as_str(), "master" | "frame" | "field" | "offset")) {
        return Vec::new();
    }
    words
}

/// The one type a file or folder name states; `None` when it states none or several.
fn component_type(name: &str, target: &[String], is_folder: bool) -> Option<Named> {
    let mut words = words(name);
    if is_folder {
        // `offset` alone is a bias folder; next to anything else ("offset50") it is a camera setting.
        let whole = name.trim().to_lowercase();
        if whole == "offset" || whole == "offsets" {
            return Some(Named { base: Base::Bias, master: false });
        }
    }
    if !target.is_empty() {
        let mut i = 0;
        while i + target.len() <= words.len() {
            if words[i..i + target.len()].iter().zip(target).all(|(w, t)| w.text == *t) {
                words.drain(i..i + target.len());
                // What stood on both sides of the target is not one word.
                if let Some(next) = words.get_mut(i) {
                    next.joined = false;
                }
            } else {
                i += 1;
            }
        }
    }

    let mut bases: Vec<Base> = Vec::new();
    let mut add = |b: Base| {
        if !bases.contains(&b) {
            bases.push(b);
        }
    };
    let mut master = false;
    let mut i = 0;
    while i < words.len() {
        let Some((base, is_master, plural)) = type_word(&words[i].text) else {
            master |= matches!(words[i].text.as_str(), "master" | "masters");
            i += 1;
            continue;
        };
        master |= is_master;
        let next = words.get(i + 1).filter(|w| w.joined).and_then(|w| type_word(&w.text));
        if let Some((next_base, _, next_plural)) = next {
            // "Dark flat", "flat-darks"; but "Darks_Flats" is a folder holding both.
            let pair = matches!((base, next_base), (Base::Dark, Base::Flat) | (Base::Flat, Base::Dark));
            if pair && !(plural && next_plural) {
                add(Base::DarkFlat);
                i += 2;
                continue;
            }
        }
        add(base);
        i += 1;
    }
    match bases.as_slice() {
        [one] => Some(Named { base: *one, master }),
        // "DarkFlats/…" written out twice, as in "DarkFlat_Dark_1s".
        [a, b] if (*a == Base::DarkFlat || *b == Base::DarkFlat)
            && [a, b].iter().all(|x| matches!(x, Base::DarkFlat | Base::Dark | Base::Flat)) =>
        {
            Some(Named { base: Base::DarkFlat, master })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ImageType::*;

    /// The type a single file or folder name states.
    fn folder(name: &str) -> Option<ImageType> {
        component_type(name, &[], true).map(Named::image_type)
    }
    fn file(name: &str) -> Option<ImageType> {
        component_type(name, &[], false).map(Named::image_type)
    }
    fn accepted(v: Verdict) -> bool {
        v == Verdict { suggested: None, reason: None }
    }
    fn conflict(t: ImageType) -> Verdict {
        Verdict { suggested: Some(t), reason: Some(ImportReviewReason::TypeConflict) }
    }

    #[test]
    fn words_that_name_a_type() {
        for (name, t) in [
            ("Light", Light),
            ("LIGHTS", Light),
            ("Light_M31_300.0s_Bin1_2600MM_gain100_20261212-203045_-10.0C_0001", Light),
            ("2026-12-12_LIGHT_Ha_300.00s_0001", Light),
            ("HaDark", Dark),
            ("DARKS", Dark),
            ("Dark Library", Dark),
            ("Flat", Flat),
            ("FlatWizard", Flat),
            ("SkyFlats 2026", Flat),
            ("flat_field", Flat),
            ("Bias", Bias),
            ("biases", Bias),
            ("masterDark_BIN-1_300.00s", MasterDark),
            ("MasterFlat", MasterFlat),
            ("masterbias", MasterBias),
            ("Master Lights", MasterLight),
            ("master-dark-flat", MasterDarkFlat),
            ("superbias", MasterBias),
        ] {
            assert_eq!(folder(name), Some(t), "{name}");
        }
        for name in ["", "M31", "Twilight", "Darkness", "2026-12-12", "Masters", "Flatiron", "Highlights"] {
            assert_eq!(folder(name), None, "{name}");
        }
    }

    #[test]
    fn dark_flat_spellings() {
        for name in [
            "DarkFlat", "DARKFLAT", "darkflats", "Dark Flats", "dark_flat", "Dark-Flats", "FlatDark", "FLATDARKS",
            "Flat Darks", "flat.dark", "Flats_Dark", "2026-12-12_DARKFLAT_1.00s_0003", "DarkFlat_Dark_1.0s",
        ] {
            assert_eq!(folder(name), Some(DarkFlat), "{name}");
        }
    }

    #[test]
    fn a_name_with_several_types_says_nothing() {
        for name in ["Darks and Flats", "Flats_Darks", "Darks, Flats, Bias", "Lights+Flats", "Bias & Darks", "Dark 2 Flat"] {
            assert_eq!(folder(name), None, "{name}");
        }
        // …and the next folder out is asked.
        assert_eq!(classify(None, None, "x", &["Darks and Bias", "Flats"]).suggested, Some(Flat));
    }

    #[test]
    fn offset_is_bias_only_as_a_whole_folder_name() {
        assert_eq!(folder("Offset"), Some(Bias));
        assert_eq!(folder("OFFSETS"), Some(Bias));
        assert_eq!(folder("offset50"), None);
        assert_eq!(folder("gain100 offset 50"), None);
        assert_eq!(file("offset"), None);
        assert_eq!(file("Light_M31_gain100_offset50_0001"), Some(Light));
        assert!(accepted(classify(Some(&Dark), None, "300s_offset50_0001", &["Darks"])));
    }

    #[test]
    fn header_and_names_that_agree_or_silent_names_accept_the_header() {
        assert!(accepted(classify(Some(&Light), Some("M31"), "Light_M31_0001", &["M31", "Light"])));
        assert!(accepted(classify(Some(&Flat), None, "0001", &["2026-12-12", "DCIM"])));
        assert!(accepted(classify(Some(&DarkFlat), None, "2026_DARKFLAT_0001", &["DARKFLAT"])));
        // The nearest name wins: a light in a folder of darks further out is still a light.
        assert!(accepted(classify(Some(&Light), None, "Light_0001", &["Darks"])));
        // A master header needs no "master" in the name.
        assert!(accepted(classify(Some(&MasterDark), None, "dark_300s", &["Darks"])));
        assert!(accepted(classify(Some(&MasterFlat), None, "masterFlat-BIN1-FILTER_Ha", &["master"])));
    }

    #[test]
    fn a_silent_header_always_asks() {
        assert_eq!(
            classify(None, None, "Capture_0001", &["Flats"]),
            Verdict { suggested: Some(Flat), reason: Some(ImportReviewReason::NoType) }
        );
        assert_eq!(
            classify(None, None, "Capture_0001", &["Desktop"]),
            Verdict { suggested: None, reason: Some(ImportReviewReason::NoType) }
        );
    }

    #[test]
    fn a_disagreement_asks_and_suggests_the_names() {
        assert_eq!(classify(Some(&Light), Some("M31"), "0001", &["Flats"]), conflict(Flat));
        assert_eq!(classify(Some(&Dark), None, "Bias_0001", &["Darks"]), conflict(Bias));
        // A raw type on a file called a master.
        assert_eq!(classify(Some(&Dark), None, "masterDark_300s", &["Masters"]), conflict(MasterDark));
        assert_eq!(classify(Some(&Light), Some("M31"), "Master_Light_M31", &["out"]), conflict(MasterLight));
    }

    #[test]
    fn asiair_dark_flats_written_as_dark_are_found_by_an_outer_folder() {
        for folders in [&["Dark flats"][..], &["1.0s", "FlatDark"], &["Flats"], &["Dark", "Flats", "M31"]] {
            assert_eq!(classify(Some(&Dark), None, "Dark_1.0s_Bin1_0001", folders), conflict(DarkFlat), "{folders:?}");
        }
        assert_eq!(classify(Some(&Dark), None, "0001", &["DarkFlat"]), conflict(DarkFlat));
        // The header that knows the type agrees with the same names.
        assert!(accepted(classify(Some(&DarkFlat), None, "Dark_1.0s_Bin1_0001", &["Dark flats"])));
        assert!(accepted(classify(Some(&Dark), None, "Dark_300.0s_Bin1_0001", &["Dark", "Autorun"])));
        assert!(accepted(classify(Some(&Flat), None, "Flat_1.0s_0001", &["Flat", "Darks"])));
    }

    #[test]
    fn the_target_name_is_not_a_type() {
        let shark = Some("Dark Shark Nebula");
        for (stem, folders) in [
            ("Dark Shark Nebula_300s_0001", &["2026-12-12"][..]),
            ("0001", &["Dark Shark Nebula"]),
            ("Dark_Shark_Nebula_Ha_0001", &["DarkSharkNebula"]),
            ("DARK-SHARK-NEBULA_0001", &["dark shark nebula", "Lights"]),
        ] {
            assert!(accepted(classify(Some(&Light), shark, stem, folders)), "{stem} {folders:?}");
        }
        // The rest of the name still counts, and the words either side of the target do not join.
        assert_eq!(classify(Some(&Light), shark, "Dark Shark Nebula_Flat_0001", &[]), conflict(Flat));
        assert_eq!(classify(Some(&Light), shark, "Dark_Dark Shark Nebula_Flat", &["Bias"]), conflict(Bias));
        // Without OBJECT nothing says that this is a target: ask.
        assert_eq!(classify(Some(&Light), None, "Dark Shark Nebula_0001", &[]), conflict(Dark));
    }

    /// SharpCap's default frame type is Light; its "target" is then the only honest thing in the header.
    #[test]
    fn an_object_that_is_itself_a_type_stays_evidence() {
        assert_eq!(classify(Some(&Light), Some("Dark"), "Dark_0001", &["Capture"]), conflict(Dark));
        assert_eq!(classify(Some(&Light), Some("Dark Frame"), "0001", &["dark"]), conflict(Dark));
    }
}
