//! Text normalization and low-latency sentence/clause chunking.

const ABBREVIATIONS: &[&str] = &[
    "dr", "dra", "sr", "sra", "srta", "prof", "profa", "mr", "mrs", "ms", "st", "etc", "fig",
    "ex", "vs", "vol", "no", "núm",
];

/// Returns true if the period at `dot_idx` looks like an abbreviation or acronym (e.g. `Dr.`, `U.S.A.`).
pub fn is_abbreviation_dot(s: &str, dot_idx: usize) -> bool {
    let before = &s[..dot_idx];
    let token_start = before
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\''))
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    let token = &before[token_start..];
    if token.is_empty() {
        return false;
    }
    // Single letter (e.g. "J." or "U.S.A.") or dotted acronym like "U.S.A"
    if token.chars().count() == 1 && token.chars().all(char::is_alphabetic) {
        return true;
    }
    if token.contains('.') && token.split('.').all(|part| part.chars().count() == 1 && part.chars().all(char::is_alphabetic)) {
        return true;
    }
    let lower = token.to_lowercase();
    ABBREVIATIONS.contains(&lower.as_str())
}

/// Split input text into chunks optimized for low Time-To-First-Audio (TTFA).
/// The first chunk is capped at 60 characters; subsequent chunks up to 240 characters.
pub fn chunk_text(input: &str) -> Vec<String> {
    let normalized = normalize_whitespace(input);
    if normalized.is_empty() {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    for block in normalized.split('\n').map(str::trim).filter(|b| !b.is_empty()) {
        for sent in split_sentences(block) {
            let mut rest = sent.trim();
            while !rest.is_empty() {
                let first = chunks.is_empty();
                let limit = if first { 60 } else { 240 };
                let min_cut = if first { 24 } else { 35 };

                if rest.chars().count() <= limit {
                    chunks.push(rest.to_string());
                    break;
                }

                let byte_limit = nth_char_byte_idx(rest, limit);
                let win = &rest[..byte_limit];

                let cut = find_last_clause_break(win, min_cut)
                    .or_else(|| find_last_space_break(win, min_cut))
                    .unwrap_or(byte_limit);

                let piece = rest[..cut].trim();
                if !piece.is_empty() {
                    chunks.push(piece.to_string());
                }
                rest = rest[cut..].trim_start();
            }
        }
    }

    chunks
}

fn normalize_whitespace(input: &str) -> String {
    let lf = input.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = lf.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let mut joined = String::with_capacity(trimmed.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\n' {
            let start = i;
            while i < chars.len() && chars[i] == '\n' {
                i += 1;
            }
            let count = i - start;
            if count >= 2 {
                joined.push_str("\n\n");
            } else {
                let prev = joined.chars().last();
                if matches!(prev, Some('.' | '!' | '?' | ':' | ';' | '…' | '\n') | None) {
                    joined.push('\n');
                } else {
                    joined.push(' ');
                }
            }
        } else {
            joined.push(chars[i]);
            i += 1;
        }
    }

    let mut out = String::with_capacity(joined.len());
    let mut prev_space = false;
    for ch in joined.chars() {
        if ch == ' ' || ch == '\t' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn split_sentences(block: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut iter = block.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if matches!(ch, '.' | '!' | '?' | '…' | ';') {
            if ch == '.' && is_abbreviation_dot(block, idx) {
                continue;
            }
            if let Some(&(next_idx, next_ch)) = iter.peek() {
                if next_ch.is_whitespace() {
                    let s = block[start..next_idx].trim();
                    if !s.is_empty() {
                        out.push(s);
                    }
                    while let Some(&(_, ws)) = iter.peek() {
                        if ws.is_whitespace() {
                            iter.next();
                        } else {
                            break;
                        }
                    }
                    start = iter.peek().map_or(block.len(), |&(i, _)| i);
                }
            } else {
                let s = block[start..].trim();
                if !s.is_empty() {
                    out.push(s);
                }
                start = block.len();
            }
        }
    }
    if start < block.len() {
        let s = block[start..].trim();
        if !s.is_empty() {
            out.push(s);
        }
    }
    out
}

fn nth_char_byte_idx(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(idx, _)| idx)
}

fn find_last_clause_break(win: &str, min_chars: usize) -> Option<usize> {
    let mut last_cut = None;
    let mut char_pos = 0usize;
    let mut iter = win.char_indices().peekable();
    while let Some((_, ch)) = iter.next() {
        char_pos += 1;
        if matches!(ch, ',' | ':' | '—' | '-') {
            let mut end_byte = None;
            let mut end_chars = char_pos;
            while let Some(&(ws_idx, ws_ch)) = iter.peek() {
                if ws_ch.is_whitespace() {
                    iter.next();
                    end_chars += 1;
                    end_byte = Some(ws_idx + ws_ch.len_utf8());
                } else {
                    break;
                }
            }
            if let Some(b) = end_byte {
                if end_chars >= min_chars {
                    last_cut = Some(b);
                }
            }
            char_pos = end_chars;
        }
    }
    last_cut
}

fn find_last_space_break(win: &str, min_chars: usize) -> Option<usize> {
    let mut last = None;
    for (ci, (bi, ch)) in win.char_indices().enumerate() {
        if ch == ' ' && ci >= min_chars {
            last = Some(bi + 1);
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_chunk_short_and_utf8_safe() {
        let txt = "A síntese de voz local permite ler qualquer texto selecionado na tela sem depender de servidores na nuvem, mantendo baixa latência e privacidade.";
        let chunks = chunk_text(txt);
        assert!(chunks.len() >= 2);
        assert!(chunks[0].chars().count() <= 60);
        assert_eq!(chunks.join(" "), txt);
    }

    #[test]
    fn collapses_single_newlines_preserves_paragraphs() {
        let txt = "Primeira linha\nsegunda linha.\n\nNovo parágrafo!";
        let chunks = chunk_text(txt);
        assert_eq!(chunks, vec!["Primeira linha segunda linha.", "Novo parágrafo!"]);
    }

    #[test]
    fn preserves_abbreviations_and_times() {
        let txt = "O Dr. Silva chegou às 12:30 com o Sr. João.";
        let chunks = chunk_text(txt);
        assert_eq!(chunks, vec![txt]);
    }
}
