//! Dynamic FFI wrapper around system `libespeak-ng.so.1` for Piper IPA phonemization.

use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use libloading::Library;
use unicode_normalization::UnicodeNormalization;

use crate::text::is_abbreviation_dot;

const AUDIO_OUTPUT_SYNCHRONOUS: c_int = 2;
const ESPEAK_CHARS_AUTO: c_int = 0;
const ESPEAK_CHARS_UTF8: c_int = 1;
const ESPEAK_PHONEMES_IPA: c_int = 0x02;
const EE_OK: c_int = 0;

const CLAUSE_INTONATION_FULL_STOP: c_int = 0x0000_0000;
const CLAUSE_INTONATION_COMMA: c_int = 0x0000_1000;
const CLAUSE_INTONATION_QUESTION: c_int = 0x0000_2000;
const CLAUSE_INTONATION_EXCLAMATION: c_int = 0x0000_3000;
const CLAUSE_TYPE_CLAUSE: c_int = 0x0004_0000;
const CLAUSE_TYPE_SENTENCE: c_int = 0x0008_0000;

const CLAUSE_PERIOD: c_int = 40 | CLAUSE_INTONATION_FULL_STOP | CLAUSE_TYPE_SENTENCE;
const CLAUSE_COMMA: c_int = 20 | CLAUSE_INTONATION_COMMA | CLAUSE_TYPE_CLAUSE;
const CLAUSE_QUESTION: c_int = 40 | CLAUSE_INTONATION_QUESTION | CLAUSE_TYPE_SENTENCE;
const CLAUSE_EXCLAMATION: c_int = 45 | CLAUSE_INTONATION_EXCLAMATION | CLAUSE_TYPE_SENTENCE;
const CLAUSE_COLON: c_int = 30 | CLAUSE_INTONATION_FULL_STOP | CLAUSE_TYPE_CLAUSE;
const CLAUSE_SEMICOLON: c_int = 30 | CLAUSE_INTONATION_COMMA | CLAUSE_TYPE_CLAUSE;

type FnInitialize = unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int;
type FnSetVoiceByName = unsafe extern "C" fn(*const c_char) -> c_int;
type FnTextToPhonemes = unsafe extern "C" fn(*mut *const c_void, c_int, c_int) -> *const c_char;
type FnTextToPhonemesWithTerminator =
    unsafe extern "C" fn(*mut *const c_void, c_int, c_int, *mut c_int) -> *const c_char;

struct EspeakApi {
    _lib: Library,
    set_voice_by_name: FnSetVoiceByName,
    text_to_phonemes: FnTextToPhonemes,
    text_to_phonemes_with_terminator: Option<FnTextToPhonemesWithTerminator>,
    current_voice: String,
}

static ESPEAK_LOCK: OnceLock<Result<Mutex<EspeakApi>, String>> = OnceLock::new();

fn init_espeak(script_dir: &Path) -> Result<&'static Mutex<EspeakApi>, String> {
    let res = ESPEAK_LOCK.get_or_init(|| {
        let lib = load_espeak_library(script_dir)?;
        let initialize: FnInitialize = unsafe {
            *lib.get::<FnInitialize>(b"espeak_Initialize\0")
                .map_err(|e| format!("símbolo espeak_Initialize ausente: {e}"))?
        };
        let set_voice_by_name: FnSetVoiceByName = unsafe {
            *lib.get::<FnSetVoiceByName>(b"espeak_SetVoiceByName\0")
                .map_err(|e| format!("símbolo espeak_SetVoiceByName ausente: {e}"))?
        };
        let text_to_phonemes: FnTextToPhonemes = unsafe {
            *lib.get::<FnTextToPhonemes>(b"espeak_TextToPhonemes\0")
                .map_err(|e| format!("símbolo espeak_TextToPhonemes ausente: {e}"))?
        };
        let text_to_phonemes_with_terminator: Option<FnTextToPhonemesWithTerminator> = unsafe {
            lib.get::<FnTextToPhonemesWithTerminator>(b"espeak_TextToPhonemesWithTerminator\0")
                .ok()
                .map(|s| *s)
        };

        let data_dir_c = resolve_espeak_data_dir(script_dir);
        let data_ptr = data_dir_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let sr = unsafe { initialize(AUDIO_OUTPUT_SYNCHRONOUS, 0, data_ptr, 0) };
        if sr < 0 {
            return Err("falha ao inicializar libespeak-ng (verifique espeak-ng-data)".to_string());
        }

        Ok(Mutex::new(EspeakApi {
            _lib: lib,
            set_voice_by_name,
            text_to_phonemes,
            text_to_phonemes_with_terminator,
            current_voice: String::new(),
        }))
    });
    res.as_ref().map_err(Clone::clone)
}

fn load_espeak_library(script_dir: &Path) -> Result<Library, String> {
    let candidates = [
        "libespeak-ng.so.1".to_string(),
        "libespeak-ng.so".to_string(),
        script_dir.join("libespeak-ng.so.1").to_string_lossy().into_owned(),
    ];
    let mut last_err = String::new();
    for cand in &candidates {
        match unsafe { Library::new(cand) } {
            Ok(lib) => return Ok(lib),
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(format!("não foi possível carregar libespeak-ng ({last_err})"))
}

fn resolve_espeak_data_dir(script_dir: &Path) -> Option<CString> {
    if let Ok(env_dir) = std::env::var("ESPEAK_DATA_PATH") {
        let p = Path::new(&env_dir);
        if p.is_dir() {
            if let Ok(c) = CString::new(env_dir) {
                return Some(c);
            }
        }
    }
    let managed = script_dir.join(".espeak-ng-data-simple-tts");
    if managed.is_dir() {
        return CString::new(managed.to_string_lossy().as_bytes()).ok();
    }
    // Fallback to system espeak-ng-data (NULL lets libespeak-ng use its compiled-in path).
    None
}

/// Phonemize text into sentences of IPA tokens with NFD normalization and `vowel_clusters` merging.
pub fn phonemize(
    script_dir: &Path,
    voice: &str,
    text: &str,
    vowel_clusters: &HashSet<Vec<String>>,
) -> Result<Vec<Vec<String>>, String> {
    let clean_text = text.replace('\0', " ");
    if clean_text.trim().is_empty() {
        return Ok(Vec::new());
    }

    let lock = init_espeak(script_dir)?;
    let mut api = lock.lock().map_err(|_| "espeak lock envenenado".to_string())?;

    if api.current_voice != voice {
        let c_voice = CString::new(voice).map_err(|_| format!("voz espeak inválida: {voice}"))?;
        let rc = unsafe { (api.set_voice_by_name)(c_voice.as_ptr()) };
        if rc != EE_OK {
            return Err(format!("espeak_SetVoiceByName falhou para '{voice}' (rc={rc})"));
        }
        api.current_voice = voice.to_string();
    }

    let clauses = if let Some(with_term) = api.text_to_phonemes_with_terminator {
        extract_clauses_with_terminator(with_term, &clean_text)?
    } else {
        extract_clauses_compat(api.text_to_phonemes, &clean_text)?
    };

    let mut all_sentences: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();

    for (raw_ph, term, end_of_sentence) in clauses {
        let mut s = strip_lang_flags(&raw_ph);
        s.push_str(term);
        if !end_of_sentence {
            s.push(' ');
        }

        for ch in s.nfd() {
            current.push(ch.to_string());
        }

        if end_of_sentence && !current.is_empty() {
            let merged = merge_vowel_clusters(&current, vowel_clusters);
            all_sentences.push(merged);
            current.clear();
        }
    }

    if !current.is_empty() {
        let merged = merge_vowel_clusters(&current, vowel_clusters);
        all_sentences.push(merged);
    }

    Ok(all_sentences)
}

fn extract_clauses_with_terminator(
    func: FnTextToPhonemesWithTerminator,
    text: &str,
) -> Result<Vec<(String, &'static str, bool)>, String> {
    let c_text = CString::new(text).map_err(|_| "texto contém byte nulo".to_string())?;
    let mut ptr = c_text.as_ptr() as *const c_void;
    let mut out = Vec::new();

    while !ptr.is_null() {
        let mut terminator: c_int = 0;
        let ph_ptr = unsafe { func(&mut ptr, ESPEAK_CHARS_AUTO, ESPEAK_PHONEMES_IPA, &mut terminator) };
        let ph_str = if ph_ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ph_ptr) }.to_string_lossy().into_owned()
        };

        let t = terminator & 0x000F_FFFF;
        let term_str = match t {
            CLAUSE_PERIOD => ".",
            CLAUSE_QUESTION => "?",
            CLAUSE_EXCLAMATION => "!",
            CLAUSE_COMMA => ",",
            CLAUSE_COLON => ":",
            CLAUSE_SEMICOLON => ";",
            _ => "",
        };
        let end_of_sentence = (t & CLAUSE_TYPE_SENTENCE) == CLAUSE_TYPE_SENTENCE;
        out.push((ph_str, term_str, end_of_sentence));
    }
    Ok(out)
}

fn extract_clauses_compat(
    func: FnTextToPhonemes,
    text: &str,
) -> Result<Vec<(String, &'static str, bool)>, String> {
    let mut out = Vec::new();
    for (seg, term, end_of_sentence) in split_clauses_preserving_punct(text) {
        if seg.trim().is_empty() {
            continue;
        }
        let c_text = CString::new(seg).map_err(|_| "texto contém byte nulo".to_string())?;
        let mut ptr = c_text.as_ptr() as *const c_void;
        let mut combined = String::new();
        while !ptr.is_null() {
            let ph_ptr = unsafe { func(&mut ptr, ESPEAK_CHARS_UTF8, ESPEAK_PHONEMES_IPA) };
            if !ph_ptr.is_null() {
                let s = unsafe { CStr::from_ptr(ph_ptr) }.to_string_lossy();
                if !combined.is_empty() && !s.is_empty() {
                    combined.push(' ');
                }
                combined.push_str(&s);
            }
        }
        out.push((combined, term, end_of_sentence));
    }
    Ok(out)
}

/// Split text into clauses preserving punctuation terminators for libespeak-ng 1.51 compatibility.
fn split_clauses_preserving_punct(text: &str) -> Vec<(&str, &'static str, bool)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut iter = text.char_indices().peekable();

    while let Some((idx, ch)) = iter.next() {
        let info = match ch {
            '.' => Some((".", true)),
            '?' => Some(("?", true)),
            '!' => Some(("!", true)),
            ',' => Some((",", false)),
            ':' => Some((":", false)),
            ';' => Some((";", false)),
            _ => None,
        };
        if let Some((term, is_sent)) = info {
            // Do not split decimal/thousand separators or times like "3.14", "1,50", "12:30".
            if matches!(ch, '.' | ',' | ':') {
                let prev_digit = idx > 0 && bytes[idx - 1].is_ascii_digit();
                let next_digit = iter.peek().is_some_and(|&(_, nc)| nc.is_ascii_digit());
                if prev_digit && next_digit {
                    continue;
                }
            }
            // Do not split abbreviations or acronyms like "Dr. Silva" or "U.S.A.".
            if ch == '.' && is_abbreviation_dot(text, idx) {
                let next_is_non_term = iter.peek().is_some_and(|&(_, nc)| !matches!(nc, '\n' | '\r'));
                if next_is_non_term {
                    continue;
                }
            }
            let end = idx + ch.len_utf8();
            let seg = text[start..idx].trim();
            if !seg.is_empty() {
                out.push((seg, term, is_sent));
            }
            start = end;
        }
    }

    if start < text.len() {
        let tail = text[start..].trim();
        if !tail.is_empty() {
            out.push((tail, "", true));
        }
    }

    out
}

/// Remove espeak-ng inline language switch tags like `(en)` or `(pt-br)`.
fn strip_lang_flags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_paren = false;
    for ch in s.chars() {
        match ch {
            '(' => in_paren = true,
            ')' if in_paren => in_paren = false,
            _ if !in_paren => out.push(ch),
            _ => {}
        }
    }
    out
}

fn merge_vowel_clusters(phones: &[String], clusters: &HashSet<Vec<String>>) -> Vec<String> {
    if clusters.is_empty() {
        return phones.to_vec();
    }
    let max_len = clusters.iter().map(Vec::len).max().unwrap_or(1);
    let mut out = Vec::with_capacity(phones.len());
    let mut i = 0;
    while i < phones.len() {
        let mut matched = None;
        let upper = max_len.min(phones.len() - i);
        for n in (2..=upper).rev() {
            let cand: Vec<String> = phones[i..i + n].to_vec();
            if clusters.contains(&cand) {
                matched = Some((n, cand.concat()));
                break;
            }
        }
        if let Some((n, merged)) = matched {
            out.push(merged);
            i += n;
        } else {
            out.push(phones[i].clone());
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_decimals_times_and_abbreviations() {
        let clauses = split_clauses_preserving_punct("Dr. Silva chegou às 12:30 com 3,50 reais. Tudo bem?");
        assert_eq!(
            clauses,
            vec![
                ("Dr. Silva chegou às 12:30 com 3,50 reais", ".", true),
                ("Tudo bem", "?", true),
            ]
        );
    }

    #[test]
    fn strips_espeak_language_flags() {
        assert_eq!(strip_lang_flags("o(en)ˈoʊ(pt)lˈa"), "oˈoʊlˈa");
    }

    #[test]
    fn merges_known_vowel_clusters() {
        let mut clusters = HashSet::new();
        clusters.insert(vec!["e".into(), "ɪ".into()]);
        let input: Vec<String> = ["b", "e", "ɪ", "r", "ɐ"].iter().map(|s| s.to_string()).collect();
        assert_eq!(merge_vowel_clusters(&input, &clusters), vec!["b", "eɪ", "r", "ɐ"]);
    }
}
