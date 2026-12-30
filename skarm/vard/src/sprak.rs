//! Språket följer datorn: svenska om den är svensk, annars engelska.

use std::sync::OnceLock;

pub fn svenska() -> bool {
    static S: OnceLock<bool> = OnceLock::new();
    *S.get_or_init(|| {
        std::env::var("TUNNELO_SPRAK")
            .ok()
            .or_else(sys_locale::get_locale)
            .is_some_and(|l| l.starts_with("sv"))
    })
}

pub fn t(sv: &'static str, en: &'static str) -> &'static str {
    if svenska() {
        sv
    } else {
        en
    }
}
