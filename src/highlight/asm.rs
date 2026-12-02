//! Assembly (GNU as, NASM / YASM, MASM; x86, ARM, RISC-V).

use super::*;

// ---- Assembly (GNU as, NASM / YASM, MASM; x86, ARM, RISC-V) ----

/// Directive words written without a dot (NASM / YASM / MASM).
pub(super) const ASM_DIRECTIVES: &[&str] = &[
    "section", "segment", "global", "globl", "extern", "bits", "default", "align", "alignb", "times", "equ", "db", "dw", "dd", "dq", "dt",
    "do", "dy", "dz", "resb", "resw", "resd", "resq", "rest", "reso", "resy", "resz", "incbin", "struc", "endstruc", "istruc", "iend", "at",
    "proc", "endp", "ends", "end", "macro", "endm", "public", "include", "includelib", "org", "cpu", "use16", "use32", "use64", "byte",
    "word", "dword", "qword", "tword", "oword", "yword", "zword", "ptr", "rel", "abs", "near", "far", "short", "strict",
];

/// C preprocessor words (`.S` files go through cpp first).
pub(super) const CPP_WORDS: &[&str] = &["include", "define", "undef", "if", "ifdef", "ifndef", "elif", "else", "endif", "pragma", "error", "warning", "line"];

/// Register names of x86 / x86-64, AArch64 / ARM and RISC-V (lower case).
pub(super) fn is_register(w: &str) -> bool {
    const FIXED: &[&str] = &[
        // x86
        "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "rsp", "rip", "eax", "ebx", "ecx", "edx", "esi", "edi", "ebp", "esp", "eip", "ax",
        "bx", "cx", "dx", "si", "di", "bp", "sp", "ip", "al", "ah", "bl", "bh", "cl", "ch", "dl", "dh", "sil", "dil", "bpl", "spl", "cs", "ds",
        "es", "fs", "gs", "ss", "rflags", "eflags", "flags", // AArch64 / ARM
        "wsp", "xzr", "wzr", "lr", "fp", "pc", "nzcv", "fpcr", "fpsr", "cpsr", "spsr", // RISC-V
        "zero", "ra", "gp", "tp",
    ];
    if FIXED.contains(&w) {
        return true;
    }
    // prefix + number in range: r8d, xmm15, x29, v0, a7…
    let split = w.find(|c: char| c.is_ascii_digit()).unwrap_or(w.len());
    let (p, rest) = w.split_at(split);
    let digits = rest.trim_end_matches(['d', 'w', 'b', 'l']);
    let Ok(n) = digits.parse::<u32>() else { return false };
    if digits.len() != rest.len() && p != "r" {
        return false; // only r8d / r8w / r8b / r8l carry a size suffix
    }
    match p {
        "r" => n <= 15,
        "x" | "w" | "v" | "q" | "d" | "s" | "h" | "b" | "z" => n <= 31,
        "xmm" | "ymm" | "zmm" => n <= 31,
        "k" | "st" | "mm" | "dr" => n <= 7,
        "cr" => n <= 15,
        "p" => n <= 15,
        "a" => n <= 7,
        "t" => n <= 6,
        "f" | "ft" | "fs" | "fa" => n <= 31,
        _ => false,
    }
}

/// One line of assembly: label (like a key), instruction (keyword),
/// directive (annotation), registers (type), immediates (number), strings
/// and comments; `/* … */` may span lines (`ST_BLOCK`).
pub(super) fn asm(line: &str, state: State, out: &mut Vec<Span>) -> State {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    if state == ST_BLOCK {
        match line.find("*/") {
            Some(e) => {
                out.push((0, e + 2, Tok::Comment));
                i = e + 2;
            }
            None => {
                out.push((0, n, Tok::Comment));
                return ST_BLOCK;
            }
        }
    }
    let mut text_start = i;
    let flush = |out: &mut Vec<Span>, from: usize, to: usize| {
        if to > from {
            out.push((from, to, Tok::Text));
        }
    };
    // `#include`, `#define`… : the whole line like C's preprocessor.
    let t = line[i..].trim_start();
    if let Some(w) = t.strip_prefix('#') {
        let word: String = w.trim_start().chars().take_while(|c| c.is_ascii_alphabetic()).collect();
        if CPP_WORDS.contains(&word.as_str()) {
            flush(out, i, n - t.len());
            out.push((n - t.len(), n, Tok::Annotation));
            return ST_NONE;
        }
    }
    let word_char = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'$' | b'?' | b'@');
    // First word of the statement: an instruction, unless a directive / label.
    let mut want_op = true;
    while i < n {
        let c = b[i];
        // comments: `;` (NASM, MASM, Apple ARM64), `//`, `/* */`, `#` + space (GNU x86)
        if c == b';' || (c == b'/' && b.get(i + 1) == Some(&b'/')) {
            flush(out, text_start, i);
            out.push((i, n, Tok::Comment));
            return ST_NONE;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            flush(out, text_start, i);
            match line[i + 2..].find("*/") {
                Some(e) => {
                    out.push((i, i + 2 + e + 2, Tok::Comment));
                    i += e + 4;
                    text_start = i;
                    continue;
                }
                None => {
                    out.push((i, n, Tok::Comment));
                    return ST_BLOCK;
                }
            }
        }
        if c == b'#' && (want_op || b.get(i + 1).is_none_or(|x| x.is_ascii_whitespace())) {
            flush(out, text_start, i);
            out.push((i, n, Tok::Comment));
            return ST_NONE;
        }
        if c == b'"' || c == b'\'' || c == b'`' {
            flush(out, text_start, i);
            let e = close_quote(b, i + 1, &[c], c != b'\'').unwrap_or(n);
            out.push((i, e, Tok::String));
            i = e;
            text_start = i;
            want_op = false;
            continue;
        }
        // immediates: `#16`, `#-1`, `#0x10` (ARM), `$42` (AT&T)
        if (c == b'#' || c == b'$') && b.get(i + 1).is_some_and(|x| x.is_ascii_digit() || *x == b'-' || *x == b'+') {
            flush(out, text_start, i);
            let e = i + 2 + b[i + 2..].iter().take_while(|x| x.is_ascii_alphanumeric() || **x == b'.').count();
            out.push((i, e, Tok::Number));
            i = e;
            text_start = i;
            continue;
        }
        // AT&T registers: %rax
        if c == b'%' && b.get(i + 1).is_some_and(|x| x.is_ascii_alphabetic()) {
            let e = i + 1 + b[i + 1..].iter().take_while(|x| x.is_ascii_alphanumeric()).count();
            if is_register(&line[i + 1..e].to_ascii_lowercase()) {
                flush(out, text_start, i);
                out.push((i, e, Tok::Type));
                i = e;
                text_start = i;
                continue;
            }
            // NASM macros / preprocessor: %define, %macro, %include
            if want_op {
                flush(out, text_start, i);
                out.push((i, e, Tok::Annotation));
                i = e;
                text_start = i;
                want_op = false;
                continue;
            }
        }
        if c.is_ascii_digit() && (i == 0 || !word_char(b[i - 1])) {
            let e = i + b[i..].iter().take_while(|x| x.is_ascii_alphanumeric() || **x == b'.' || **x == b'_').count();
            flush(out, text_start, i);
            // `1:` is a numeric local label
            if want_op && b.get(e) == Some(&b':') {
                out.push((i, e + 1, Tok::Key));
                i = e + 1;
            } else {
                out.push((i, e, Tok::Number));
                i = e;
                want_op = false;
            }
            text_start = i;
            continue;
        }
        if word_char(c) && (i == 0 || !word_char(b[i - 1])) {
            let e = i + b[i..].iter().take_while(|x| word_char(**x)).count();
            let w = &line[i..e];
            let lw = w.to_ascii_lowercase();
            flush(out, text_start, i);
            if b.get(e) == Some(&b':') && want_op {
                out.push((i, e + 1, Tok::Key)); // label
                i = e + 1;
                text_start = i;
                continue;
            }
            // symbol relocations: msg@PAGE, foo@GOTPCREL, func@plt
            let (name, reloc) = match w.find('@') {
                Some(a) if a > 0 => (&lw[..a], Some(i + a)),
                _ => (lw.as_str(), None),
            };
            let kind = if w.starts_with('.') && want_op || ASM_DIRECTIVES.contains(&name) {
                Some(Tok::Annotation)
            } else if want_op {
                Some(Tok::Keyword)
            } else if is_register(name) || name.split_once('.').is_some_and(|(r, _)| is_register(r)) {
                Some(Tok::Type)
            } else {
                None
            };
            let end_name = reloc.unwrap_or(e);
            match kind {
                Some(k) => out.push((i, end_name, k)),
                None => out.push((i, end_name, Tok::Text)),
            }
            if let Some(a) = reloc {
                out.push((a, e, Tok::Annotation));
            }
            // The instruction / directive is the statement head; what follows
            // are operands.
            want_op = false;
            if kind == Some(Tok::Keyword) {
                // NASM data definitions: `msg db "hi"` — `msg` is a label.
                let rest = line[e..].trim_start();
                let next: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
                if ASM_DIRECTIVES.contains(&next.as_str()) && !next.is_empty() {
                    out.pop();
                    out.push((i, e, Tok::Key));
                    want_op = true;
                }
            }
            i = e;
            text_start = i;
            continue;
        }
        i += 1;
    }
    flush(out, text_start, n);
    ST_NONE
}
