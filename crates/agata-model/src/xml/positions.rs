//! Batch resolution of byte offsets to 1-based line and UTF-16 column (ADR-0021).

/// A 1-based line and a 1-based column in UTF-16 code units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineCol {
    pub(crate) line: u32,
    pub(crate) column: u32,
}

/// Resolves byte offsets in `text` to positions, in the order of `offsets`.
///
/// One forward pass over the text for all offsets: O(n + k log k) time and
/// O(k) memory. `\n`, `\r\n` and a lone `\r` end a line. An offset inside a
/// UTF-8 sequence counts as the next character boundary; an offset past the
/// end counts as the end.
pub(crate) fn resolve(text: &str, offsets: &[u32]) -> Vec<LineCol> {
    let bytes = text.as_bytes();
    let mut order: Vec<usize> = (0..offsets.len()).collect();
    order.sort_unstable_by_key(|&i| offsets[i]);

    let mut out = vec![LineCol { line: 1, column: 1 }; offsets.len()];
    let mut line: u32 = 1;
    // Bytes before `pos` have been scanned for line breaks.
    let mut pos = 0;
    // `column` is the column at byte `col_pos`, which is on the current line.
    let mut col_pos = 0;
    let mut column: u32 = 1;
    for i in order {
        let target = ceil_char_boundary(text, offsets[i] as usize);
        while pos < target {
            match bytes[pos] {
                b'\n' => {}
                b'\r' if bytes.get(pos + 1) == Some(&b'\n') => pos += 1,
                b'\r' => {}
                _ => {
                    pos += 1;
                    continue;
                }
            }
            pos += 1;
            line = line.saturating_add(1);
            col_pos = pos;
            column = 1;
        }
        if target > col_pos {
            let units = text[col_pos..target].encode_utf16().count();
            column = column.saturating_add(u32::try_from(units).unwrap_or(u32::MAX));
            col_pos = target;
        }
        out[i] = LineCol { line, column };
    }
    out
}

fn ceil_char_boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lc(line: u32, column: u32) -> LineCol {
        LineCol { line, column }
    }

    /// DEP-3, ADR-0021: `\n`, `\r\n` and a lone `\r` each end a line.
    #[test]
    fn positions_lines_for_lf_crlf_and_lone_cr() {
        let text = "ab\ncd\r\nef\rgh";
        //          0123 456 7 89 0 12
        let got = resolve(text, &[0, 1, 3, 5, 7, 8, 10, 11, 12, 99]);
        assert_eq!(
            got,
            vec![
                lc(1, 1),
                lc(1, 2),
                lc(2, 1),
                lc(2, 3),
                lc(3, 1),
                lc(3, 2),
                lc(4, 1),
                lc(4, 2),
                lc(4, 3),
                lc(4, 3), // past the end clamps to the end
            ]
        );
    }

    /// DEP-3, ADR-0021: columns count UTF-16 code units (astral = 2).
    #[test]
    fn positions_columns_count_utf16_units() {
        // 'ä' is 2 bytes / 1 unit, '€' 3 bytes / 1 unit, '😀' 4 bytes / 2 units.
        let text = "ä€😀x\n😀y";
        let got = resolve(text, &[2, 5, 9, 10, 11, 15]);
        assert_eq!(
            got,
            vec![lc(1, 2), lc(1, 3), lc(1, 5), lc(1, 6), lc(2, 1), lc(2, 3)]
        );
        // An offset inside a UTF-8 sequence counts as the next boundary.
        assert_eq!(resolve(text, &[6]), vec![lc(1, 5)]);
    }

    fn naive(text: &str, offset: usize) -> LineCol {
        let (mut line, mut column, mut prev_cr) = (1, 1, false);
        for (at, ch) in text.char_indices() {
            if at >= offset {
                break;
            }
            match ch {
                '\n' if prev_cr => {}
                '\n' | '\r' => {
                    line += 1;
                    column = 1;
                }
                _ => column += ch.len_utf16() as u32,
            }
            prev_cr = ch == '\r';
        }
        LineCol { line, column }
    }

    /// ADR-0021: the batch pass equals a naive per-offset scan, in request order.
    #[test]
    fn positions_batch_matches_naive_for_unsorted_offsets() {
        let text = "<a>\r\n  <b x='ä'/>\r <c>😀\n\n</c>\r\r\n€</a>";
        let mut offsets: Vec<u32> = text
            .char_indices()
            .map(|(at, _)| at as u32)
            .chain([text.len() as u32])
            .collect();
        // Deterministic shuffle, with duplicates.
        offsets.reverse();
        offsets.rotate_left(7);
        offsets.extend_from_slice(&[3, 3, 0]);
        let got = resolve(text, &offsets);
        for (o, g) in offsets.iter().zip(&got) {
            assert_eq!(*g, naive(text, *o as usize), "offset {o}");
        }
    }
}
