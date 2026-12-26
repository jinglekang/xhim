//! Prepare training-only counts and aligned phonetic labels, never user input.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    fs::{self, File},
    hash::{Hash, Hasher},
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
};

const DIR: &str = "data/processed/language";
const LENGTH: usize = 12;

#[derive(Deserialize)]
struct Encoding {
    english: Vec<String>,
    chars: HashMap<char, String>,
    phrases: HashMap<String, String>,
    groups: HashMap<String, String>,
}

struct Labels {
    english: HashMap<String, u16>,
    chars: HashMap<char, String>,
    phrases: HashMap<char, Vec<(String, String)>>,
    groups: HashMap<([u8; 2], char), u16>,
}

impl Labels {
    fn new(data: Encoding) -> Result<Self> {
        ensure!(data.english.len() <= 18000, "too many English labels");
        let mut groups = HashMap::new();
        for (code, chars) in data.groups {
            let pair = code.as_bytes().try_into().context("invalid syllable")?;
            for (i, ch) in chars.chars().enumerate() {
                ensure!(i < 60);
                groups.insert((pair, ch), i as u16 + 1);
            }
        }
        let mut phrases: HashMap<_, Vec<_>> = HashMap::new();
        for (word, keys) in data.phrases {
            let c = word.chars().next().context("empty phrase")?;
            ensure!(keys.len() == word.chars().count() * 2);
            phrases.entry(c).or_default().push((word, keys));
        }
        for choices in phrases.values_mut() {
            choices.sort_by_key(|(word, _)| std::cmp::Reverse(word.len()));
        }
        let english = data
            .english
            .into_iter()
            .enumerate()
            .map(|(i, w)| (w, i as u16))
            .collect();
        Ok(Self {
            english,
            chars: data.chars,
            phrases,
            groups,
        })
    }

    // The count model folds case, while the supervised stream keeps it
    // as a target. An unknown pronunciation only invalidates the latter.
    fn encode(&self, mut text: &str, output: &mut Example) -> Result<()> {
        output.tokens.clear();
        output.tokens.push(1);
        output.labels.clear();
        output.keys.clear();
        let mut aligned = true;
        while let Some(c) = text.chars().next() {
            if c.is_ascii_alphabetic() {
                let n = text.bytes().take_while(u8::is_ascii_alphanumeric).count();
                let word = &text[..n];
                append_latin(&mut output.keys, word);
                let id = self.english.get(&word.to_ascii_lowercase());
                output.tokens.push(id.map_or(3, |i| i + 32));
                let case = if !word.bytes().any(|b| b.is_ascii_uppercase()) {
                    1
                } else if !word.bytes().any(|b| b.is_ascii_lowercase()) {
                    2
                } else if c.is_ascii_uppercase()
                    && !word[1..].bytes().any(|b| b.is_ascii_uppercase())
                {
                    3
                } else {
                    4
                };
                output.labels.push([id.map_or(701, |i| i + 704), case]);
                text = &text[n..];
            } else if c.is_ascii_digit() {
                let n = text.bytes().take_while(u8::is_ascii_digit).count();
                append_latin(&mut output.keys, &text[..n]);
                output.tokens.push(4);
                output.labels.push([702, 5]);
                text = text.trim_start_matches(|c: char| c.is_ascii_digit());
            } else if c.is_ascii_whitespace() {
                text = &text[c.len_utf8()..];
            } else {
                ensure!(('一'..='鿿').contains(&c), "unexpected training token");
                let (word, code) = self
                    .phrases
                    .get(&c)
                    .and_then(|v| v.iter().find(|(w, _)| text.starts_with(w)))
                    .map_or_else(
                        || (&text[..c.len_utf8()], self.chars.get(&c)),
                        |(w, k)| (w.as_str(), Some(k)),
                    );
                output.tokens.extend(word.chars().map(|ch| ch as u16));
                if let Some(code) = code {
                    ensure!(
                        code.len() == 2 * word.chars().count()
                            && code.bytes().all(|b| b.is_ascii_lowercase())
                    );
                    for (ch, &[a, b]) in word.chars().zip(code.as_bytes().as_chunks::<2>().0) {
                        let label = self.groups.get(&([a, b], ch)).copied().unwrap_or(61);
                        output
                            .keys
                            .extend([[a - b'a' + 1, label as u8 + 4], [b - b'a' + 1, 4]]);
                        let syllable = u16::from(a - b'a') * 26 + u16::from(b - b'a') + 1;
                        output.labels.push([syllable, label]);
                    }
                } else {
                    aligned = false;
                }
                text = &text[word.len()..];
            }
        }
        if !aligned {
            output.labels.clear();
            output.keys.clear();
        }
        Ok(())
    }
}

#[derive(Default)]
struct Example {
    tokens: Vec<u16>,
    labels: Vec<[u16; 2]>,
    keys: Vec<[u8; 2]>,
}

fn append_latin(dst: &mut Vec<[u8; 2]>, letters: &str) {
    dst.extend(letters.bytes().map(|c| {
        if c.is_ascii_digit() {
            [c - b'0' + 27, 3]
        } else {
            [
                c.to_ascii_lowercase() - b'a' + 1,
                if c.is_ascii_uppercase() { 2 } else { 1 },
            ]
        }
    }));
}

// Labels 1..3 are literal tokens, 4 a final, 5..65 an initial plus
// homophone class. Keep both keys of a syllable in the same window.
fn windows(mut part: &[[u8; 2]], mut out: impl Write) -> Result<()> {
    const MAX: usize = LENGTH * 2;
    while part.len() >= 4 {
        let mut n = part.len().min(MAX);
        if n < part.len() {
            if part[n][1] == 4 {
                n -= 1;
            } else if part[n][1] < 4 {
                let mut start = n;
                while start > 0 && part[start - 1][1] < 4 {
                    start -= 1;
                }
                if start >= 4 {
                    n = start;
                }
            }
        }
        let mut buf = [[0; 2]; MAX];
        buf[..n].copy_from_slice(&part[..n]);
        out.write_all(buf.as_flattened())?;
        part = &part[n..];
    }
    Ok(())
}

// The statistics collapse unknown English words to one ID. Neural training
// must keep different spellings and case labels distinct.
fn training_key(line: &str, wiki: bool) -> u64 {
    let mut hash = DefaultHasher::new();
    if wiki
        && line.bytes().any(|b| b.is_ascii_digit())
        && !line.bytes().any(|b| b.is_ascii_alphabetic())
    {
        let mut digit = false;
        for b in line.bytes().filter(|b| !b.is_ascii_whitespace()) {
            if b.is_ascii_digit() {
                if !digit {
                    hash.write_u8(b'0');
                }
                digit = true;
            } else {
                hash.write_u8(b);
                digit = false;
            }
        }
    } else {
        line.hash(&mut hash);
    }
    hash.finish()
}

fn wiki_heading(line: &str) -> bool {
    matches!(
        line,
        "参考资料"
            | "参考文献"
            | "外部链接"
            | "外部连结"
            | "参见"
            | "另见"
            | "延伸阅读"
            | "相关条目"
    )
}

fn collect(
    name: &str,
    encoder: &Labels,
    seen: &mut HashSet<u64>,
    examples: &mut HashSet<u64>,
    tokens: &mut Vec<u16>,
) -> Result<()> {
    let base = Path::new(DIR);
    let parent = if name.starts_with("wiki-") || name == "dialogue" {
        base
    } else {
        base.parent().unwrap()
    };
    let input = BufReader::new(File::open(parent.join(format!("{name}.txt")))?);
    let mut labels = BufWriter::new(File::create(base.join(format!("{name}.bin")))?);
    let mut keys = BufWriter::new(File::create(base.join(format!("{name}.keys")))?);
    let mut sample = Example::default();
    let wiki = name.starts_with("wiki-");
    let deduplicate = wiki || matches!(name, "talk" | "dialogue");
    let mut previous = String::new();
    let (mut lines, mut headings, mut repeated, mut no_target) = (0, 0, 0, 0);
    for line in input.lines() {
        let line = line?;
        lines += 1;
        if wiki && wiki_heading(&line) {
            headings += 1;
            continue;
        }
        let duplicate = if deduplicate {
            !examples.insert(training_key(&line, wiki))
        } else {
            line == previous
        };
        if duplicate {
            repeated += 1;
            continue;
        }
        encoder.encode(&line, &mut sample)?;
        previous = line;
        windows(&sample.keys, &mut keys)?;
        for part in sample.labels.chunks(LENGTH).filter(|s| s.len() >= 2) {
            // Neither syllable model has a target for an all-Latin window
            // or for characters outside the pronunciation groups.
            if name != "dev" && !part.iter().any(|&[c, n]| c < 700 && (1..=60).contains(&n)) {
                no_target += 1;
                continue;
            }
            let mut buf = [0; LENGTH * 4];
            for (pair, dst) in part.iter().zip(buf.as_chunks_mut::<4>().0) {
                dst[..2].copy_from_slice(&pair[0].to_le_bytes());
                dst[2..].copy_from_slice(&pair[1].to_le_bytes());
            }
            labels.write_all(&buf)?;
        }
        if !matches!(name, "extra" | "dev") && sample.tokens.len() >= 3 {
            let mut hash = DefaultHasher::new();
            sample.tokens.hash(&mut hash);
            if seen.insert(hash.finish()) {
                tokens.extend_from_slice(&sample.tokens);
                tokens.extend_from_slice(&[2, 0, 0, 0]);
            }
        }
    }
    println!(
        "{name}: lines={lines} headings={headings} duplicates={repeated} no_target_windows={no_target}"
    );
    labels.flush()?;
    keys.flush()?;
    Ok(())
}

fn counts(name: &str, tokens: &[u16]) -> Result<()> {
    let mut writer = BufWriter::new(File::create(Path::new(DIR).join(format!("{name}.counts")))?);
    // One order at a time. Zero separates clauses and cannot be a token.
    let mut keys = Vec::<u64>::with_capacity(tokens.len());
    for n in 1..=4 {
        keys.clear();
        for block in tokens.windows(n) {
            if block[0] != 0 && block[n - 1] != 0 {
                keys.push(block.iter().fold(0, |key, &t| (key << 16) | u64::from(t)));
            }
        }
        keys.sort_unstable();
        let mut rows = 0;
        for run in keys.chunk_by(|a, b| a == b) {
            if name != "mdn" && n == 4 && run.len() == 1 {
                continue;
            }
            writer.write_all(&run[0].to_le_bytes())?;
            writer.write_all(&u32::try_from(run.len())?.to_le_bytes())?;
            rows += 1;
        }
        println!("{name} {n}-grams: {rows}");
    }
    writer.flush()?;
    Ok(())
}

pub fn run() -> Result<()> {
    let input = fs::read(Path::new(DIR).join("encoding.json"))?;
    let encoder = Labels::new(serde_json::from_slice(&input)?)?;
    for (name, files) in [
        (
            "mdn",
            vec!["mdn".to_owned(), "extra".to_owned(), "dev".to_owned()],
        ),
        ("talk", vec!["talk".to_owned(), "dialogue".to_owned()]),
        ("wiki", (0..18).map(|i| format!("wiki-{i}")).collect()),
    ] {
        let mut tokens = Vec::new();
        let mut seen = HashSet::new();
        let mut examples = HashSet::new();
        for file in files {
            collect(&file, &encoder, &mut seen, &mut examples, &mut tokens)
                .with_context(|| format!("failed to encode {file}"))?;
        }
        drop(examples);
        drop(seen);
        counts(name, &tokens)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_templates_do_not_merge_identifiers_or_names() {
        assert_eq!(
            training_key("1998年2月1日", true),
            training_key("2024年11月15日", true)
        );
        assert_ne!(training_key("第2课", false), training_key("第3课", false));
        for (a, b) in [
            ("使用HTTP2", "使用HTTP3"),
            ("用Git提交", "用git提交"),
            ("行鹤", "行和"),
            ("使用abc", "使用def"),
        ] {
            assert_ne!(training_key(a, true), training_key(b, true));
        }
        assert!(wiki_heading("参考资料"));
        assert!(!wiki_heading("查看参考资料"));
    }

    #[test]
    fn training_windows_preserve_syllables_and_complete_identifiers() {
        let mut keys = vec![[1, 1]; 23];
        keys.extend([[2, 5], [3, 4], [4, 6], [5, 4]]);
        let mut encoded = Vec::new();
        windows(&keys, &mut encoded).unwrap();
        assert_eq!(&encoded[46..48], &[0, 0]);
        assert_eq!(&encoded[48..56], keys[23..].as_flattened());

        let mut keys = [[2, 5], [3, 4]].repeat(11);
        append_latin(&mut keys, "Web2");
        let mut encoded = Vec::new();
        windows(&keys, &mut encoded).unwrap();
        assert_eq!(&encoded[44..48], &[0; 4]);
        assert_eq!(&encoded[48..56], &[23, 2, 5, 1, 2, 1, 29, 3]);
    }
}
