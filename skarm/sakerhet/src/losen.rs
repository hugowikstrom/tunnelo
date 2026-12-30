//! Koder och lösenord: skapa, städa och bedöma.

/// Utan tecken som går att blanda ihop.
const TECKEN: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
pub const KOD_LANGD: usize = 8;
pub const MINST: usize = 14;

/// Engångskod, visad som `ABCD-2345`.
pub fn ny_kod() -> String {
    let k = crate::slump(TECKEN, KOD_LANGD);
    format!("{}-{}", &k[..4], &k[4..])
}
pub fn stada_kod(k: &str) -> String {
    k.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}
/// Fast lösenord med knappt hundra bitars slump: `abcde-fghjk-mnpqr-stuvw`.
pub fn nytt_losen() -> String {
    let t = crate::slump(TECKEN, 20).to_lowercase();
    [&t[..5], &t[5..10], &t[10..15], &t[15..]].join("-")
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Svagt {
    Kort,
    /// Få olika tecken, eller en följd.
    Enformigt,
    Vanligt,
}

const VANLIGA: &[&str] = &[
    "password",
    "passw0rd",
    "losenord",
    "lösenord",
    "qwerty",
    "qwertz",
    "asdf",
    "letmein",
    "welcome",
    "valkommen",
    "välkommen",
    "admin",
    "tunnelo",
    "iloveyou",
    "monkey",
    "dragon",
    "sommar",
    "vinter",
    "summer",
    "winter",
    "hemligt",
    "secret",
    "changeme",
    "abc123",
    "abcdef",
];

/// Duger ett lösenord som användaren hittat på själv?
pub fn bedom(l: &str, id: &str) -> Result<(), Svagt> {
    let t: Vec<char> = l.to_lowercase().chars().collect();
    if t.len() < MINST {
        return Err(Svagt::Kort);
    }
    let mut olika = t.clone();
    olika.sort_unstable();
    olika.dedup();
    let foljd = t.windows(2).filter(|p| (p[1] as i32 - p[0] as i32).abs() <= 1).count();
    if olika.len() < 7 || foljd * 2 > t.len() {
        return Err(Svagt::Enformigt);
    }
    // Det som blir kvar när vanliga ord räknats bort ska räcka för sig självt.
    let mut rest: String = t.iter().collect::<String>().replace(id, "");
    for v in VANLIGA {
        rest = rest.replace(v, "");
    }
    if rest.chars().count() < MINST - 4 {
        return Err(Svagt::Vanligt);
    }
    Ok(())
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn egna_losenord_bedoms() {
        for (l, ska) in [
            ("kort", Err(Svagt::Kort)),
            ("aaaaaaaaaaaaaaaaaa", Err(Svagt::Enformigt)),
            ("1234567890123456", Err(Svagt::Enformigt)),
            ("Password2027!!", Err(Svagt::Vanligt)),
            ("tunnelo tunnelo admin 27", Err(Svagt::Vanligt)),
            ("blå cykel under bron", Ok(())),
        ] {
            assert_eq!(bedom(l, "123456789"), ska, "{l}");
        }
        for _ in 0..50 {
            assert_eq!(bedom(&nytt_losen(), "123456789"), Ok(()));
        }
    }

    #[test]
    fn koden_overlever_stadning() {
        let k = ny_kod();
        assert_eq!(k.len(), KOD_LANGD + 1);
        assert_eq!(stada_kod(&k.to_lowercase()), k.replace('-', ""));
        assert_ne!(k, ny_kod());
    }
}
