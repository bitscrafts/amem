use super::*;

/// A digit-free word for tests that need many DISTINCT concepts.
///
/// `format!("word{i}")` cannot be used here: the shape filter (spec-05 R2)
/// drops any token containing three or more digits, so `word042` would not
/// be a concept at all and the test would measure nothing.
pub(super) fn word_like(i: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    let mut n = i;
    let mut body = String::new();
    loop {
        body.push(LETTERS[n % 26] as char);
        n /= 26;
        if n == 0 {
            break;
        }
        n -= 1;
    }
    // Two constraints from the extractor, both of which would silently
    // empty a corpus built from this helper:
    //   * the length filter keeps tokens of >= 4 chars, so a 1-2 letter
    //     body is dropped;
    //   * the shape filter keeps tokens with 0-2 digits, so digits cannot
    //     be used to pad.
    // A fixed 4-letter prefix plus the letter-encoded index satisfies both.
    format!("wxyz{body}")
}
mod part1;
mod part2;
