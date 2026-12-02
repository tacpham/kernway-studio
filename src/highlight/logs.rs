//! Log files.

use super::*;

// ---- Log files ----

/// Timestamp prefix, then the first log-level keyword on the line; whole
/// stack-trace lines (`at …`, `Caused by:`) are shown as errors.
pub(super) fn log(line: &str, out: &mut Vec<Span>) {
    // Leading timestamp: digits, '-', ':', '.', ',', ' ', 'T'
    let b = line.as_bytes();
    let mut ts = 0;
    if b.first().is_some_and(|c| c.is_ascii_digit()) {
        while ts < b.len() && (b[ts].is_ascii_digit() || b" -:.,T".contains(&b[ts])) && ts < 32 {
            ts += 1;
        }
        out.push((0, ts, Tok::Time));
    }
    let level = [
        ("ERROR", Tok::Error),
        ("SEVERE", Tok::Error),
        ("FATAL", Tok::Error),
        ("Exception", Tok::Error),
        ("WARN", Tok::Warn),
        ("INFO", Tok::Info),
        ("DEBUG", Tok::Debug),
        ("TRACE", Tok::Debug),
    ]
    .iter()
    .filter_map(|(w, t)| line[ts..].find(w).map(|p| (p + ts, w.len(), *t)))
    .min_by_key(|x| x.0);
    let is_trace = line.trim_start().starts_with("at ") || line.starts_with("Caused by:");
    if is_trace {
        out.push((ts, line.len(), Tok::Error));
        return;
    }
    match level {
        Some((p, len, t)) => {
            out.push((ts, p, Tok::Text));
            out.push((p, p + len, t));
            let rest_tok = if t == Tok::Error { Tok::Error } else { Tok::Text };
            out.push((p + len, line.len(), rest_tok));
        }
        None => out.push((ts, line.len(), Tok::Text)),
    }
}
