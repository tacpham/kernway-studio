//! Fuzzy matching for Go to File, Go to Symbol and Search Everywhere, the
//! way IntelliJ matches: the typed letters in order, not necessarily
//! together (`ordctl` → `OrderController`), preferring the starts of words
//! (camel humps, after `_ - . /` and spaces), letters that follow each other,
//! and a match early in the name. Spaces split the pattern: every part must
//! match. A pattern with `/` is matched against the whole relative path.

/// How well `pattern` matches `text`: a score (higher is better) and the
/// character indexes that matched; `None` when it does not match.
pub fn score(pattern: &str, text: &str) -> Option<(i64, Vec<usize>)> {
    let parts: Vec<&str> = pattern.split_whitespace().collect();
    if parts.is_empty() {
        return Some((0, vec![]));
    }
    let chars: Vec<char> = text.chars().collect();
    let mut total = 0;
    let mut all = vec![];
    for p in parts {
        let (s, idx) = one(&p.chars().collect::<Vec<_>>(), &chars)?;
        total += s;
        all.extend(idx);
    }
    all.sort_unstable();
    all.dedup();
    Some((total, all))
}

fn is_start(chars: &[char], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let (p, c) = (chars[i - 1], chars[i]);
    matches!(p, '_' | '-' | '.' | '/' | '\\' | ' ' | ':' | '$') || (p.is_lowercase() && c.is_uppercase()) || (!p.is_ascii_digit() && c.is_ascii_digit())
}

/// One part of the pattern: the best placement by dynamic programming
/// (each pattern letter at a text position after the previous one).
fn one(p: &[char], t: &[char]) -> Option<(i64, Vec<usize>)> {
    let (n, m) = (p.len(), t.len());
    if n > m {
        return None;
    }
    const NO: i64 = i64::MIN / 4;
    // best[i][j]: best score with p[..=i] placed, p[i] at t[j].
    let mut best = vec![vec![NO; m]; n];
    let mut from = vec![vec![usize::MAX; m]; n];
    let eq = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    for i in 0..n {
        // The best of the previous row up to j-1 (with its column), for gaps.
        let mut run: (i64, usize) = (NO, usize::MAX);
        for j in 0..m {
            if i > 0 && j > 0 && best[i - 1][j - 1] > run.0 {
                run = (best[i - 1][j - 1], j - 1);
            }
            if !eq(p[i], t[j]) {
                continue;
            }
            let mut bonus = 1;
            if is_start(t, j) {
                bonus += 8;
            }
            if i == 0 {
                // Earlier in the text is better; the very start is best.
                best[i][j] = bonus + if j == 0 { 12 } else { -(j as i64).min(10) };
                continue;
            }
            // Right after the previous letter, or after a gap (a small cost).
            let next = if j > 0 && best[i - 1][j - 1] > NO { best[i - 1][j - 1] + 6 } else { NO };
            let gap = if run.0 > NO { run.0 - 2 } else { NO };
            let (s, k) = if next >= gap { (next, j.wrapping_sub(1)) } else { (gap, run.1) };
            if s > NO {
                best[i][j] = s + bonus;
                from[i][j] = k;
            }
        }
    }
    // The first of the best (ties: the earlier letter).
    let (j, s) = best[n - 1].iter().enumerate().fold((usize::MAX, NO), |acc, (j, &s)| if s > acc.1 { (j, s) } else { acc });
    if j == usize::MAX || s <= NO {
        return None;
    }
    let mut idx = vec![0; n];
    let mut j = j;
    for i in (0..n).rev() {
        idx[i] = j;
        j = from[i][j];
    }
    // Shorter texts win ties (`Order` before `OrderHistory` for "order").
    Some((s * 4 - m as i64, idx))
}

/// Score of a file: its name first (much better), else its relative path.
pub fn file(pattern: &str, rel: &str) -> Option<(i64, Vec<usize>)> {
    let name_at = rel.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    let name = &rel[name_at..];
    let offset = rel[..name_at].chars().count();
    // `Order.java:12` → the file part.
    let pattern = pattern.split_once(':').filter(|(_, l)| l.chars().all(|c| c.is_ascii_digit())).map(|(f, _)| f).unwrap_or(pattern);
    if !pattern.contains(['/', '\\'])
        && let Some((s, idx)) = score(pattern, name)
    {
        // The whole name (without its extension), or its beginning, typed.
        let stem = name.split('.').next().unwrap_or(name).to_lowercase();
        let typed = pattern.trim().to_lowercase();
        let exact = if stem == typed { 200 } else if stem.starts_with(&typed) { 80 } else { 0 };
        return Some((s + 1000 + exact, idx.into_iter().map(|i| i + offset).collect()));
    }
    score(pattern, rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank<'a>(p: &str, items: &[&'a str]) -> Vec<&'a str> {
        let mut v: Vec<(i64, &str)> = items.iter().filter_map(|t| file(p, t).map(|(s, _)| (s, *t))).collect();
        v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        v.into_iter().map(|x| x.1).collect()
    }

    #[test]
    fn humps_words_and_order() {
        assert_eq!(score("ordctl", "OrderController").map(|x| x.1), Some(vec![0, 1, 2, 5, 8, 11]));
        assert_eq!(score("oc", "OrderController").map(|x| x.1), Some(vec![0, 5]), "word starts preferred");
        assert!(score("xyz", "OrderController").is_none());
        assert!(score("co", "OrderController").is_some(), "in order only, anywhere");
        assert!(score("oo", "Order").is_none(), "each letter once");
        assert!(score("order ctl", "OrderController").is_some(), "parts");
    }

    #[test]
    fn files_rank_like_intellij() {
        let files = ["src/main/java/shop/OrderController.java", "src/main/java/shop/Order.java", "src/test/java/shop/OrderControllerTest.java", "docs/order-flow.md", "src/main/java/shop/CartService.java"];
        assert_eq!(rank("order", &files)[0], "src/main/java/shop/Order.java");
        assert_eq!(rank("OrdCon", &files)[..2], ["src/main/java/shop/OrderController.java", "src/test/java/shop/OrderControllerTest.java"]);
        assert_eq!(rank("cs", &files)[0], "src/main/java/shop/CartService.java");
        assert_eq!(rank("test/order", &files), ["src/test/java/shop/OrderControllerTest.java"]);
        assert_eq!(rank("Order.java:12", &files)[0], "src/main/java/shop/Order.java");
        // Matched letters are in the path's coordinates.
        let (_, idx) = file("cart", "src/main/java/shop/CartService.java").unwrap();
        assert_eq!(idx, vec![19, 20, 21, 22]);
    }
}
