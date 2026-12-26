//! Python `difflib` の `SequenceMatcher.ratio()` と `get_close_matches()`(似た名前を探すのに使う)。
//!
//! 探し方(いちばん長く一致するところを先に取り、左右を同じように分けていく)も、同じ長さのときの選び方も
//! Python と同じにしてある。一致の数が違うと「似ている度合い」が変わり、候補の順が Python 版と変わるため。
//! 文字は Python の文字列と同じく 1 字(Unicode の 1 つの番号)ずつ比べる。

use std::collections::{HashMap, HashSet};

/// Python `SequenceMatcher(None, a, b, autojunk=autojunk).ratio()`。
pub fn ratio(a: &str, b: &str, autojunk: bool) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    2.0 * matches(&a, &b, autojunk) as f64 / total as f64
}

/// 一致した文字の数(Python `sum(m.size for m in get_matching_blocks())`)。
fn matches(a: &[char], b: &[char], autojunk: bool) -> usize {
    // b2j: b の文字 → 出てくる位置(Python `__chain_b`。isjunk は無し)
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (i, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(i);
    }
    let n = b.len();
    if autojunk && n >= 200 {
        let ntest = n / 100 + 1;
        let popular: HashSet<char> = b2j.iter().filter(|(_, v)| v.len() > ntest).map(|(c, _)| *c).collect();
        for c in popular {
            b2j.remove(&c);
        }
    }
    let mut queue = vec![(0usize, a.len(), 0usize, b.len())];
    let mut total = 0;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(a, b, &b2j, alo, ahi, blo, bhi);
        if k > 0 {
            total += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    total
}

/// Python `find_longest_match`(junk が無いときの道)。
fn longest(a: &[char], b: &[char], b2j: &HashMap<char, Vec<usize>>, alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for i in alo..ahi {
        let mut next: HashMap<usize, usize> = HashMap::new();
        if let Some(js) = b2j.get(&a[i]) {
            for &j in js {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = if j == 0 { 0 } else { *j2len.get(&(j - 1)).unwrap_or(&0) } + 1;
                next.insert(j, k);
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
        }
        j2len = next;
    }
    // 多すぎて外した文字(autojunk)は、見つけた一致の前後に同じものが続けば足す(Python と同じ)
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi && bestj + bestsize < bhi && a[besti + bestsize] == b[bestj + bestsize] {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

/// Python `difflib.get_close_matches(word, possibilities, n, cutoff)`(似ている順。同じなら名前の大きい順)。
pub fn close_matches(word: &str, possibilities: &[String], n: usize, cutoff: f64) -> Vec<String> {
    let mut got: Vec<(f64, &String)> = Vec::new();
    for x in possibilities {
        // Python は seq1 = x、seq2 = word(autojunk は既定の True で word の側に掛かる)
        let r = ratio(x, word, true);
        if r >= cutoff {
            got.push((r, x));
        }
    }
    got.sort_by(|p, q| q.0.partial_cmp(&p.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| q.1.cmp(p.1)));
    got.into_iter().take(n).map(|(_, x)| x.clone()).collect()
}

/// Python の `round(x)`(偶数への丸め)。
pub fn py_round(x: f64) -> i64 {
    let f = x.floor();
    let d = x - f;
    let r = if d > 0.5 {
        f + 1.0
    } else if d < 0.5 {
        f
    } else if (f as i64) % 2 == 0 {
        f
    } else {
        f + 1.0
    };
    r as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_like_python() {
        // Python: SequenceMatcher(None, a, b).ratio()
        assert!((ratio("abcd", "bcde", false) - 0.75).abs() < 1e-12);
        assert!((ratio("0-1-1_はんまー", "0-1-1_ハンマー", false) - 0.7).abs() < 1e-12);
        assert!((ratio("", "", false) - 1.0).abs() < 1e-12);
        assert!((ratio("private thread", "private volatile", false) - 0.6666666666666666).abs() < 1e-12);
        assert_eq!(py_round(0.5), 0);
        assert_eq!(py_round(1.5), 2);
        assert_eq!(py_round(66.66), 67);
    }

    #[test]
    fn close_matches_like_python() {
        let words: Vec<String> = ["ape", "apple", "peach", "puppy"].iter().map(|s| s.to_string()).collect();
        assert_eq!(close_matches("appel", &words, 3, 0.6), vec!["apple", "ape"]);
    }
}
