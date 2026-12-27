//! The words a publication sheet writes by itself, in the language asked for (#3740): its
//! headings, its reference lines, a UTM projection's name and its credit line. A handful of
//! strings that belong to the sheet, not to the interface: a Portuguese sheet may be made from an
//! English interface, and the other way round, so they are kept here rather than in the
//! interface's catalogues.

/// A language a publication sheet can be written in, and the words it writes in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetLanguage {
    /// Its code, as `"language"` takes it.
    pub code: &'static str,
    /// Its name, in English.
    pub name: &'static str,
    /// The sources' and the cartographic reference's headings.
    pub headings: [&'static str; 2],
    /// The reference's lines: the projection's, and the datum's without and with a graticule.
    pub projection: &'static str,
    pub datum: &'static str,
    pub datum_graticule: &'static str,
    /// What the reference line calls a measured grid: in a UTM zone, with MGRS labels, or in
    /// another system.
    pub utm_grid: &'static str,
    pub mgrs_grid: &'static str,
    pub grid: &'static str,
    /// What a measured grid's step is counted in when its system's unit is neither the metre nor
    /// the foot.
    pub units: &'static str,
    /// What a UTM zone is called before its number (`UTM zone 24S`).
    pub utm_zone: &'static str,
    /// The credit line when `"author"` isn't given.
    pub credit: &'static str,
    /// Whether its numbers take a decimal comma when `"decimal"` isn't given.
    pub comma: bool,
    /// Whether its `{date}` reads day first, `04/12/2026`, rather than `2026-12-04`.
    pub day_first: bool,
}

/// The languages a publication sheet is written in, English (the default) first. Another is a
/// row added here.
pub const PUBLICATION_LANGUAGES: [SheetLanguage; 3] = [
    SheetLanguage {
        code: "en",
        name: "English",
        headings: ["Sources", "Cartographic reference"],
        projection: "Projection: {projection}",
        datum: "Datum: {datum}",
        datum_graticule: "Datum: {datum} · Graticule: {grid}",
        utm_grid: "UTM grid",
        mgrs_grid: "MGRS grid",
        grid: "Grid",
        units: "units",
        utm_zone: "UTM zone",
        credit: "Made with RustGIS · {date}",
        comma: false,
        day_first: false,
    },
    SheetLanguage {
        code: "pt",
        name: "Portuguese",
        headings: ["Fontes", "Referência cartográfica"],
        projection: "Projeção: {projection}",
        datum: "Datum: {datum}",
        datum_graticule: "Datum: {datum} · Gratícula: {grid}",
        utm_grid: "Quadrícula UTM",
        mgrs_grid: "Quadrícula MGRS",
        grid: "Quadrícula",
        units: "unidades",
        utm_zone: "UTM fuso",
        credit: "Feito com o RustGIS · {date}",
        comma: true,
        day_first: true,
    },
    SheetLanguage {
        code: "es",
        name: "Spanish",
        headings: ["Fuentes", "Referencia cartográfica"],
        projection: "Proyección: {projection}",
        datum: "Datum: {datum}",
        datum_graticule: "Datum: {datum} · Retícula: {grid}",
        utm_grid: "Cuadrícula UTM",
        mgrs_grid: "Cuadrícula MGRS",
        grid: "Cuadrícula",
        units: "unidades",
        utm_zone: "UTM huso",
        credit: "Hecho con RustGIS · {date}",
        comma: true,
        day_first: true,
    },
];

impl SheetLanguage {
    /// English, the language a sheet is written in unless asked otherwise.
    pub const ENGLISH: SheetLanguage = PUBLICATION_LANGUAGES[0];

    /// The language of `code` (any case, trimmed; a region such as `pt-BR` reads as its language),
    /// or `None` when no sheet is written in it.
    pub fn of(code: &str) -> Option<SheetLanguage> {
        let code = code.trim();
        let base = code.split(['-', '_']).next().unwrap_or(code);
        PUBLICATION_LANGUAGES.into_iter().find(|l| l.code.eq_ignore_ascii_case(base))
    }

    /// The cartographic reference's lines, with a graticule or without one (`{projection}`,
    /// `{datum}` and `{grid}` are filled with the sheet's).
    pub fn reference(self, graticule: bool) -> [&'static str; 2] {
        [self.projection, if graticule { self.datum_graticule } else { self.datum }]
    }

    /// A projection's name with a UTM zone's called as this language calls it.
    pub fn projection_name(self, name: &str) -> String {
        match name.strip_prefix("UTM zone ") {
            Some(zone) if self.utm_zone != "UTM zone" => format!("{} {zone}", self.utm_zone),
            _ => name.to_string(),
        }
    }
}

/// The codes of [`PUBLICATION_LANGUAGES`], as a refusal lists them: `en, pt or es`.
pub(in crate::cmd::layout) fn language_codes() -> String {
    let codes: Vec<&str> = PUBLICATION_LANGUAGES.iter().map(|l| l.code).collect();
    match codes.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => codes.join(", "),
    }
}

/// A `"language"` parameter: the sheet's language; `None` when not given (or null).
pub(in crate::cmd::layout) fn sheet_language(p: &serde_json::Value) -> Result<Option<SheetLanguage>, String> {
    match p.get("language").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => {
            let code = v.as_str().ok_or_else(|| format!("language is text: {}", language_codes()))?;
            SheetLanguage::of(code).map(Some).ok_or_else(|| format!("unknown language '{}': {}", code.trim(), language_codes()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// English keeps the words the sheet always wrote.
    #[test]
    fn english_is_the_sheet_as_it_was() {
        let en = SheetLanguage::ENGLISH;
        assert_eq!(en.headings, ["Sources", "Cartographic reference"]);
        assert_eq!(en.credit, "Made with RustGIS · {date}");
        assert_eq!(en.reference(true), ["Projection: {projection}", "Datum: {datum} · Graticule: {grid}"]);
        assert_eq!(en.reference(false), ["Projection: {projection}", "Datum: {datum}"]);
        assert_eq!(en.projection_name("UTM zone 24S"), "UTM zone 24S");
        assert!(!en.comma && !en.day_first);
    }

    #[test]
    fn a_language_is_read_by_its_code() {
        assert_eq!(SheetLanguage::of(" PT-br ").map(|l| l.code), Some("pt"));
        assert_eq!(SheetLanguage::of("es").map(|l| l.projection_name("UTM zone 24S")), Some("UTM huso 24S".into()));
        assert_eq!(SheetLanguage::of("pt").map(|l| l.projection_name("Lambert")), Some("Lambert".into()));
        assert!(SheetLanguage::of("xx").is_none());
        assert_eq!(language_codes(), "en, pt or es");
    }
}
