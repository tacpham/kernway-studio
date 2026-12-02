//! How hard a master password is to guess — checked before it is accepted.
//!
//! The vault file may end up anywhere a Git repository goes, so an attacker
//! can try passwords offline, forever. What protects it is mostly the
//! password itself; the key derivation (Argon2id) only makes each try slow.
//!
//! The estimate is deliberately simple and conservative:
//! * a password from the list of the most common ones (or built from one, like
//!   `Password@2026`) is rejected outright;
//! * otherwise the search space is `alphabet ^ length`, where the alphabet is
//!   the character classes used (lower 26, upper 26, digits 10, symbols 33),
//!   with repeated characters and runs (`aaaa`, `1234`, `abcd`, `qwer`) not
//!   counted; a pass-phrase of 4+ words is credited per word instead;
//! * the time to crack assumes the attacker tries [`GUESSES_PER_SECOND`].
//!
//! Accepted: at least 12 characters (or 4 words) and about 50 bits — at the
//! assumed attacker speed, ~1 800 years on average for one GPU rig.

/// Attacker speed assumed for the estimate: a powerful GPU rig against
/// Argon2id with kernway's parameters (generous to the attacker).
pub const GUESSES_PER_SECOND: f64 = 10_000.0;

/// Bits required to accept a password.
pub const MIN_BITS: f64 = 50.0;

/// Passwords and roots seen on the top of every leaked list.
const COMMON: &[&str] = &[
    "password", "passw0rd", "123456", "12345678", "123456789", "1234567890", "qwerty", "qwertyuiop", "abc123", "111111",
    "iloveyou", "admin", "administrator", "welcome", "letmein", "monkey", "dragon", "master", "login", "princess",
    "football", "baseball", "sunshine", "shadow", "superman", "trustno1", "changeme", "secret", "default", "root",
    "toor", "test", "guest", "oracle", "postgres", "mysql", "kernway", "matkhau", "123123", "000000", "654321",
    "zaq12wsx", "1q2w3e4r", "asdfgh", "zxcvbn", "hello", "summer", "winter", "spring", "autumn",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Strength {
    /// Estimated entropy in bits.
    pub bits: f64,
    /// 0 = rejected … 4 = very strong (for a meter).
    pub score: u8,
    /// Human estimate of the time to crack ("3 minutes", "centuries").
    pub crack_time: String,
    /// Why it is refused (None = acceptable).
    pub problem: Option<String>,
}

fn words(pw: &str) -> Vec<&str> {
    pw.split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '.').filter(|w| w.chars().count() >= 3).collect()
}

/// Characters that add information: repeats and keyboard / alphabet runs
/// beyond the first character do not.
fn effective_len(pw: &str) -> usize {
    let c: Vec<char> = pw.to_lowercase().chars().collect();
    let mut n = 0;
    for i in 0..c.len() {
        let repeat = i > 0 && c[i] == c[i - 1];
        let run = i > 0 && (c[i] as i32 - c[i - 1] as i32).abs() == 1;
        let qwerty = i > 0 && ["qwertyuiop", "asdfghjkl", "zxcvbnm", "1234567890"].iter().any(|row| row.contains(&format!("{}{}", c[i - 1], c[i])));
        if !(repeat || run || qwerty) {
            n += 1;
        }
    }
    n.max(1)
}

fn human(seconds: f64) -> String {
    let units = [(31_557_600.0 * 100.0, "centuries"), (31_557_600.0, "years"), (2_629_800.0, "months"), (86_400.0, "days"), (3_600.0, "hours"), (60.0, "minutes")];
    if seconds > 31_557_600.0 * 1e6 {
        return "practically never".into();
    }
    for (u, name) in units {
        if seconds >= u {
            let v = seconds / u;
            return if name == "centuries" { format!("{:.0} centuries", v) } else { format!("{:.0} {name}", v) };
        }
    }
    if seconds >= 1.0 { format!("{seconds:.0} seconds") } else { "instantly".into() }
}

/// Rate a candidate master password.
pub fn check(pw: &str) -> Strength {
    let lower = pw.to_lowercase();
    // Strip digits/symbols around a word: "Password@2026" → "password".
    let core: String = lower.chars().filter(|c| c.is_alphabetic()).collect();
    let common = COMMON.iter().any(|c| lower == *c || core == *c || (core.len() >= 4 && c.len() >= 5 && core.contains(c)));
    let ws = words(pw);
    let passphrase = ws.len() >= 4;
    let classes: f64 = [
        (pw.chars().any(|c| c.is_ascii_lowercase()), 26.0),
        (pw.chars().any(|c| c.is_ascii_uppercase()), 26.0),
        (pw.chars().any(|c| c.is_ascii_digit()), 10.0),
        (pw.chars().any(|c| !c.is_ascii_alphanumeric()), 33.0),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, n)| n)
    .sum::<f64>()
    .max(10.0);
    let mut bits = effective_len(pw) as f64 * classes.log2();
    if passphrase {
        // A word people pick is worth ~13 bits (not the 14+ of a truly random
        // word from a 20 000-word list); never more than the characters give.
        bits = bits.min(ws.len() as f64 * 13.0);
    }
    if common {
        bits = bits.min(20.0); // ≈ a position in a leaked list
    }
    let seconds = 2f64.powf(bits) / 2.0 / GUESSES_PER_SECOND; // on average half the space
    let len = pw.chars().count();
    let problem = if pw.is_empty() {
        Some("enter a master password".into())
    } else if common {
        Some("this is (based on) one of the most common passwords".into())
    } else if len < 12 && !passphrase {
        Some("use at least 12 characters, or 4 or more words".into())
    } else if bits < MIN_BITS {
        Some("too predictable — mix letters, digits and symbols, or use a longer pass-phrase".into())
    } else {
        None
    };
    let score = match (problem.is_some(), bits) {
        (true, _) => 0,
        (false, b) if b < 60.0 => 2,
        (false, b) if b < 90.0 => 3,
        _ => 4,
    };
    Strength { bits, score, crack_time: human(seconds), problem }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratings() {
        assert!(check("Password@2026").problem.is_some(), "common root");
        assert!(check("qwerty123456").problem.is_some(), "keyboard runs");
        assert!(check("short1!").problem.is_some(), "too short");
        assert!(check("aaaaaaaaaaaaaaaa").problem.is_some(), "repeats");
        let ok = check("Tr4m-xu0ng!Bien#9");
        assert!(ok.problem.is_none() && ok.score >= 3, "{ok:?}");
        let phrase = check("ca phe sua da buoi sang");
        assert!(phrase.problem.is_none(), "{phrase:?}");
        // A common password falls in minutes; a strong one takes longer than anyone waits.
        assert!(check("Password@2026").bits <= 20.0);
        assert!(!check("Password@2026").crack_time.contains("years"));
        assert!(check("Tr4m-xu0ng!Bien#9").crack_time.contains("centuries") || check("Tr4m-xu0ng!Bien#9").crack_time == "practically never");
    }
}
