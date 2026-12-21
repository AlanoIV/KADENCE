//! Lightweight Thai / English UI localization for KADENCE.

use crate::storage::Lang;

pub fn t(lang: Lang, th: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Th => th,
        Lang::En => en,
    }
}

pub const COUNTRIES: &[(&str, &str)] = &[
    ("Thailand", "ไทย (Thailand)"),
    ("United States", "United States"),
    ("Japan", "日本 (Japan)"),
    ("South Korea", "한국 (South Korea)"),
    ("Singapore", "Singapore"),
    ("United Kingdom", "United Kingdom"),
    ("Germany", "Deutschland (Germany)"),
    ("Other", "Other / International"),
];
