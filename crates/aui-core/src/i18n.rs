//! Languages and translation.
//!
//! Persian text lives in one gettext file, `lang/fa/LC_MESSAGES/ffmpeg-aui-gui.po`. The
//! Slint window reads it through Slint's own translations (`@tr`), and the Rust side reads
//! the same file here, so a string is translated once. The English text is the key; a
//! string without a translation is shown in English.
//!
//! Also here: normalization of what people type (Persian digits, Arabic letter forms,
//! half-spaces) so the request parser sees one canonical form.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Fa,
}

impl Lang {
    /// BCP 47 code (also the folder name under `lang/`).
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fa => "fa",
        }
    }

    pub fn from_code(code: &str) -> Lang {
        if code.trim().to_ascii_lowercase().starts_with("fa") {
            Lang::Fa
        } else {
            Lang::En
        }
    }

    pub fn is_rtl(self) -> bool {
        self == Lang::Fa
    }

    /// The language's own name.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fa => "فارسی",
        }
    }
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == Lang::Fa as u8 {
        Lang::Fa
    } else {
        Lang::En
    }
}

pub fn is_rtl() -> bool {
    lang().is_rtl()
}

const FA_PO: &str = include_str!("../../../lang/fa/LC_MESSAGES/ffmpeg-aui-gui.po");

fn unquote(line: &str) -> Option<String> {
    let s = line.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Some(out)
}

/// Parses a `.po` file into (msgid, msgstr) pairs. Contexts and plurals are not used.
pub fn parse_po(text: &str) -> Vec<(String, String)> {
    #[derive(PartialEq)]
    enum In {
        None,
        Id,
        Str,
    }
    let mut out = Vec::new();
    let (mut id, mut msg, mut state) = (String::new(), String::new(), In::None);
    let mut flush = |id: &mut String, msg: &mut String| {
        if !id.is_empty() && !msg.is_empty() {
            out.push((std::mem::take(id), std::mem::take(msg)));
        } else {
            id.clear();
            msg.clear();
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with("msgctxt") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut msg);
            id = unquote(rest).unwrap_or_default();
            state = In::Id;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            msg = unquote(rest).unwrap_or_default();
            state = In::Str;
        } else if line.starts_with('"') {
            match state {
                In::Id => id.push_str(&unquote(line).unwrap_or_default()),
                In::Str => msg.push_str(&unquote(line).unwrap_or_default()),
                In::None => {}
            }
        }
    }
    flush(&mut id, &mut msg);
    out
}

fn fa_map() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| parse_po(FA_PO).into_iter().collect())
}

/// Translates `s` into the current language (English text is the key).
pub fn tr(s: &str) -> String {
    match lang() {
        Lang::En => s.to_string(),
        Lang::Fa => fa_map().get(s).cloned().unwrap_or_else(|| s.to_string()),
    }
}

/// Whether a Persian translation exists for `s` (used by tests of manifest text).
pub fn has_translation(s: &str) -> bool {
    fa_map().contains_key(s)
}

/// Like [`tr`], then fills the numbered placeholders `{1}`, `{2}`… from `args`.
pub fn tr_fmt(template: &str, args: &[String]) -> String {
    let mut s = tr(template);
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{}}}", i + 1), a);
    }
    s
}

/// `tf!("Updated {1}.", name)` → translated, with `{1}` replaced by `name.to_string()`.
#[macro_export]
macro_rules! tf {
    ($template:expr $(, $arg:expr)* $(,)?) => {
        $crate::i18n::tr_fmt($template, &[$(($arg).to_string()),*])
    };
}

/// A label made of parts joined with " · " (composite widgets: "Cut · Start"): each part
/// is translated on its own.
pub fn tr_label(label: &str) -> String {
    if lang() == Lang::En {
        return label.to_string();
    }
    if has_translation(label) {
        return tr(label);
    }
    label
        .split(" · ")
        .map(|part| part.split(" + ").map(tr).collect::<Vec<_>>().join(" + "))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// ASCII digits for Persian (۰-۹) and Arabic-Indic (٠-٩) digits.
fn ascii_digit(c: char) -> Option<char> {
    match c {
        '۰'..='۹' => char::from_u32('0' as u32 + (c as u32 - '۰' as u32)),
        '٠'..='٩' => char::from_u32('0' as u32 + (c as u32 - '٠' as u32)),
        _ => None,
    }
}

/// One canonical form of what the user typed or dictated: ASCII digits and punctuation,
/// Persian letter forms (ي→ی, ك→ک), and no half-spaces, tatweel or diacritics.
pub fn normalize(text: &str) -> String {
    text.chars()
        .filter_map(|c| {
            if let Some(d) = ascii_digit(c) {
                return Some(d);
            }
            match c {
                'ي' | 'ى' => Some('ی'),
                'ك' => Some('ک'),
                'ۀ' => Some('ه'),
                'أ' | 'إ' | 'ٱ' => Some('ا'),
                '،' | '٫' => Some(if c == '٫' { '.' } else { ',' }),
                '؟' => Some('?'),
                '؛' => Some(';'),
                '٬' | '\u{200c}' | '\u{200d}' | '\u{0640}' => None,
                '\u{064b}'..='\u{065f}' | '\u{0670}' => None,
                _ => Some(c),
            }
        })
        .collect()
}

/// True if the text contains Persian/Arabic letters.
pub fn has_persian(text: &str) -> bool {
    text.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    #[test]
    fn normalizes_persian_input() {
        assert_eq!(normalize("از ۰:۱۵ تا ۱:۲۵"), "از 0:15 تا 1:25");
        assert_eq!(normalize("كم‌حجم كن"), "کمحجم کن");
        assert_eq!(normalize("۱٫۵ برابر،"), "1.5 برابر,");
        assert_eq!(normalize("hello 720p"), "hello 720p");
        assert!(has_persian("برش 10"));
        assert!(!has_persian("cut 10"));
    }

    #[test]
    fn po_parser_handles_escapes_and_continuations() {
        let po = "msgid \"\"\nmsgstr \"Language: fa\\n\"\n\nmsgid \"Say \\\"hi\\\"\"\nmsgstr \"سلام\"\n\nmsgid \"Long\"\n\"er\"\nmsgstr \"طولانی\"\n";
        let pairs = parse_po(po);
        assert_eq!(pairs, vec![("Say \"hi\"".to_string(), "سلام".to_string()), ("Longer".to_string(), "طولانی".to_string())]);
    }

    #[test]
    fn formats_placeholders() {
        set_lang(Lang::En);
        assert_eq!(tr_fmt("Updated {1} and {2}.", &["a".into(), "b".into()]), "Updated a and b.");
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                rust_files(&p, out);
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "slint")) {
                out.push(p);
            }
        }
    }

    /// Finds `marker("literal"` and returns the literals.
    fn literals(src: &str, marker: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = src;
        while let Some(at) = rest.find(marker) {
            let before = rest[..at].chars().last();
            rest = &rest[at + marker.len()..];
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !marker.starts_with('@') {
                continue;
            }
            let mut lit = String::new();
            let mut chars = rest.chars();
            let mut escaped = false;
            for c in chars.by_ref() {
                if escaped {
                    match c {
                        'n' => lit.push('\n'),
                        other => lit.push(other),
                    }
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    found.push(lit);
                    break;
                } else {
                    lit.push(c);
                }
            }
        }
        found
    }

    /// Removes the whitespace between "(" and a string literal, so multi-line calls are found too.
    fn squash(src: &str) -> String {
        let mut out = String::with_capacity(src.len());
        let mut chars = src.chars().peekable();
        while let Some(c) = chars.next() {
            out.push(c);
            if c == '(' {
                let mut ws = String::new();
                while let Some(&n) = chars.peek() {
                    if n.is_whitespace() {
                        ws.push(n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if chars.peek() != Some(&'"') {
                    out.push_str(&ws);
                }
            }
        }
        out
    }

    /// Every string passed to tr(), tf!() or @tr() has a Persian translation.
    #[test]
    fn every_translatable_string_is_translated() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        for d in ["crates", "apps"] {
            rust_files(&root.join(d), &mut files);
        }
        let map = fa_map();
        let mut missing = Vec::new();
        for f in files.iter().filter(|f| !f.ends_with("i18n.rs")) {
            let src = squash(&fs::read_to_string(f).unwrap());
            for marker in ["tr(\"", "tf!(\"", "@tr(\"", "tr_label(\""] {
                for lit in literals(&src, marker) {
                    if !map.contains_key(&lit) {
                        missing.push(format!("{}: {lit}", f.file_name().unwrap().to_string_lossy()));
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "{} strings without a Persian translation:\n{}", missing.len(), missing.join("\n"));
    }
}
