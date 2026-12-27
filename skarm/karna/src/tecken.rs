//! Tecken → keysym. Mutter letar upp tangenten som ger tecknet i skrivbordets
//! layout, och gör ingenting om det inte finns någon. Det här fyller luckorna.

/// Nordiska layouter har `~`, `^` och accenterna som döda tangenter.
pub fn doda_tangenter(layout: &str) -> bool {
    ["se", "no", "dk", "fi"].contains(&layout)
}

const DODA: [(u32, char, &str, &str); 5] = [
    (0xfe50, '`', "àèìòùÀÈÌÒÙ", "aeiouAEIOU"),
    (0xfe51, '\0', "áéíóúýÁÉÍÓÚÝ", "aeiouyAEIOUY"),
    (0xfe52, '^', "âêîôûÂÊÎÔÛ", "aeiouAEIOU"),
    (0xfe53, '~', "ãñõÃÑÕ", "anoANO"),
    (0xfe57, '\0', "ëïüÿËÏÜ", "eiuyEIU"),
];

/// Börjar det med en död tangent?
pub fn sammansatt(keysymer: &[u32]) -> bool {
    DODA.iter().any(|d| d.0 == keysymer[0])
}

/// Keysymerna att trycka i tur och ordning.
pub fn keysymer(c: char, doda: bool) -> Vec<u32> {
    // Telefoner byter gärna ut de här. Mutter når dem inte (Skift + AltGr) och
    // skriver då fel tecken, och i en terminal är det enkla ändå det rätta.
    match c {
        '‘' | '’' => return vec!['\'' as u32],
        '–' | '—' => return vec!['-' as u32],
        '…' => return vec!['.' as u32; 3],
        _ => {}
    }
    if doda {
        for (dod, ensam, ihop, bas) in DODA {
            if c == ensam && c != '\0' {
                return vec![dod, ' ' as u32];
            }
            if let Some(b) = ihop.chars().position(|i| i == c).and_then(|n| bas.chars().nth(n)) {
                return vec![dod, b as u32];
            }
        }
    }
    vec![match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        '\u{8}' => 0xff08,
        '€' => 0x20ac, // har en egen kod från tiden före Unicode
        '“' => 0xad2,
        '”' => 0xad3,
        c if (c as u32) < 0x100 => c as u32,
        c => 0x0100_0000 | c as u32,
    }]
}

#[test]
fn varje_tecken_far_ratt_tangenter() {
    assert_eq!(keysymer('a', true), [0x61]);
    assert_eq!(keysymer('ö', true), [0xf6]);
    assert_eq!(keysymer('~', true), [0xfe53, 0x20]);
    assert_eq!(keysymer('~', false), [0x7e]);
    assert_eq!(keysymer('é', true), [0xfe51, 0x65]);
    assert_eq!(keysymer('Ü', true), [0xfe57, 0x55]);
    assert_eq!(keysymer('€', false), [0x20ac]);
    assert_eq!(keysymer('\0', true), [0]);
    assert_eq!(keysymer('…', true), [0x2e; 3]);
    for (_, _, ihop, bas) in DODA {
        assert_eq!(ihop.chars().count(), bas.len());
    }
    assert!(doda_tangenter("se") && !doda_tangenter("us") && !doda_tangenter("se+nodeadkeys"));
}
