//! Sprache der Texte, die der Nutzer sieht (Karten, Statuszeilen, Risiko- und Lochtexte in ORSA).
//!
//! ORSA schreibt seine Oberflächensprache als `ui_language = "de" | "en"` nach `current.toml`;
//! fehlt sie (ältere ORSA), gilt Deutsch. Bewusst ohne i18n-Rahmenwerk: Texte stehen als
//! `match`-Tabellen bei ihrem Erzeuger, Zahlen formatiert [`Lang::num`] / [`Lang::int`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Oberflächensprache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    /// Deutsch: Dezimalkomma, Tausenderpunkt („1.234,5“).
    #[default]
    De,
    /// Englisch: Dezimalpunkt, Tausenderkomma („1,234.5“).
    En,
}

impl Lang {
    /// Aus einem Sprachcode („de“, „en“, „en-US“, „English“ …); leer oder unbekannt: Deutsch.
    pub fn from_code(code: &str) -> Lang {
        let c = code.trim().to_ascii_lowercase();
        if c.starts_with("en") { Lang::En } else { Lang::De }
    }

    /// Sprachcode („de“ bzw. „en“).
    pub fn code(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
        }
    }

    /// Text je Sprache.
    pub fn pick<'a>(self, de: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::De => de,
            Lang::En => en,
        }
    }

    fn separators(self) -> (char, char) {
        match self {
            Lang::De => ('.', ','),
            Lang::En => (',', '.'),
        }
    }

    /// Ganze Zahl mit Tausendertrenner („2.179“ bzw. „2,179“).
    pub fn int(self, n: impl TryInto<usize>) -> String {
        let (sep, _) = self.separators();
        let d = n.try_into().unwrap_or(usize::MAX).to_string();
        let mut out = String::with_capacity(d.len() + d.len() / 3);
        for (i, c) in d.chars().enumerate() {
            if i > 0 && (d.len() - i) % 3 == 0 {
                out.push(sep);
            }
            out.push(c);
        }
        out
    }

    /// Zahl mit `decimals` Nachkommastellen und Tausendertrenner („1.234,5“ bzw. „1,234.5“).
    /// Ohne „-0“: eine auf null gerundete negative Zahl hat kein Vorzeichen.
    pub fn num(self, x: f32, decimals: usize) -> String {
        let (_, point) = self.separators();
        let text = format!("{:.*}", decimals, x.abs());
        let (int, frac) = text.split_once('.').map_or((text.as_str(), None), |(i, f)| (i, Some(f)));
        let sign = if x < 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b)) { "-" } else { "" };
        let int = self.int(int.parse::<usize>().unwrap_or(0));
        match frac {
            Some(f) => format!("{sign}{int}{point}{f}"),
            None => format!("{sign}{int}"),
        }
    }
}

/// Deutsche Wörter, die in englischen Texten nicht vorkommen dürfen (Prüfhilfe für Tests).
pub const GERMAN_WORDS: [&str; 13] =
    ["Saugnapf", "Überhang", "Lagevorschläge", "Netz", "Halt", "kippen", "Loch", "Stützen", "hinten", "vorne", "oben", "unten", "keine"];

/// Spuren deutscher Texte in `text` (Prüfhilfe für Tests der englischen Oberfläche): Wörter aus
/// [`GERMAN_WORDS`], Tausenderpunkt („1.234“) und Dezimalkomma („26,6“). Leer = sauber.
pub fn german_traces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = GERMAN_WORDS.iter().filter(|w| text.contains(*w)).map(|w| (*w).to_owned()).collect();
    let c: Vec<char> = text.chars().collect();
    let digits = |from: usize| c[from..].iter().take_while(|d| d.is_ascii_digit()).count();
    for i in 1..c.len() {
        if !c[i - 1].is_ascii_digit() || !matches!(c[i], '.' | ',') {
            continue;
        }
        let n = digits(i + 1);
        // „1.234“: Punkt vor genau drei Ziffern; „26,6“ / „0,50“: Komma vor einer oder zwei
        let german = match c[i] {
            '.' => n == 3,
            _ => (1..=2).contains(&n),
        };
        if german {
            let start = i.saturating_sub(digits_back(&c, i));
            out.push(c[start..(i + 1 + n)].iter().collect());
        }
    }
    out
}

fn digits_back(c: &[char], i: usize) -> usize {
    c[..i].iter().rev().take_while(|d| d.is_ascii_digit()).count()
}

#[cfg(test)]
mod tests {
    use super::{Lang, german_traces};

    #[test]
    fn finds_german_traces() {
        assert!(german_traces("Suction cup 1,234.5 mm² · 26.6° · 1,600").is_empty());
        assert_eq!(german_traces("Saugnapf 1.234 mm"), ["Saugnapf", "1.234"]);
        assert_eq!(german_traces("26,6 mm, 3 holes"), ["26,6"]);
    }

    #[test]
    fn numbers_per_language() {
        assert_eq!(Lang::De.num(1234.56, 2), "1.234,56");
        assert_eq!(Lang::En.num(1234.56, 2), "1,234.56");
        assert_eq!(Lang::De.int(2179), "2.179");
        assert_eq!(Lang::En.int(2179), "2,179");
        assert_eq!(Lang::En.num(-0.04, 1), "0.0");
        assert_eq!(Lang::De.num(-3.26, 1), "-3,3");
        assert_eq!(Lang::En.num(26.61, 1), "26.6");
    }

    #[test]
    fn codes() {
        assert_eq!(Lang::from_code("en"), Lang::En);
        assert_eq!(Lang::from_code(" EN-us "), Lang::En);
        assert_eq!(Lang::from_code("de"), Lang::De);
        assert_eq!(Lang::from_code(""), Lang::De);
        assert_eq!(Lang::default(), Lang::De);
    }
}
