use super::{Candidate, Engine, QueryOptions, add_raw, is_code};
use regex::Regex;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i-u:https?://[a-z0-9._~:/?#@!$&*+=%-]*[a-z0-9_~/#=%-]|",
        r"[a-z0-9_+.-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+|",
        r"(?:[a-z0-9-]+\.)+(?:com|cn|org|net|edu|io|dev|app|js|py|json|md|txt)\b|",
        r"[a-z0-9]+(?:_[a-z0-9]+)+(?:\.\d+)*|[a-z0-9]+|\.{3})|(?s:.)"
    ))
    .unwrap()
});

fn mark<'a>(value: &'a str, quotes: &mut [bool; 2]) -> &'a str {
    match value {
        "," => "，",
        "." => "。",
        "?" => "？",
        "!" => "！",
        ";" => "；",
        ":" => "：",
        "(" => "（",
        ")" => "）",
        "[" => "【",
        "]" => "】",
        "<" => "《",
        ">" => "》",
        "\\" => "、",
        "..." => "……",
        "\"" => {
            quotes[0] = !quotes[0];
            if quotes[0] { "“" } else { "”" }
        }
        "'" => {
            quotes[1] = !quotes[1];
            if quotes[1] { "‘" } else { "’" }
        }
        _ => value,
    }
}
fn number_tail(input: &str) -> usize {
    let mut pos = 0;
    while let Some(&b) = input.as_bytes().get(pos) {
        if !matches!(b, b'.' | b':' | b',') {
            break;
        }
        let n = input[pos + 1..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if n == 0 || b == b',' && n != 3 {
            break;
        }
        pos += n + 1;
    }
    pos
}

fn split(input: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < input.len() {
        if pos > 0 && input.as_bytes()[pos - 1].is_ascii_digit() {
            let tail = number_tail(&input[pos..]);
            if tail > 0 {
                out.push((&input[pos..pos + tail], false));
                pos += tail;
                continue;
            }
        }
        let m = TOKEN.find_at(input, pos).unwrap();
        let s = m.as_str();
        if s.bytes().all(|b| b.is_ascii_alphanumeric()) {
            for j in (0..s.len()).step_by(64) {
                out.push((&s[j..s.len().min(j + 64)], true));
            }
        } else {
            out.push((s, false));
        }
        pos = m.end();
    }
    out
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Composition {
    pub prefix: String,
    pub suffix: String,
    pub code: String,
    pub items: Arc<[Candidate]>,
    pub prefix_parts: Vec<String>,
    pub suffix_parts: Vec<String>,
    pub prefix_cost: f64,
}

fn context_tail(prefix: &str, context: &str) -> String {
    prefix
        .chars()
        .rev()
        .chain(context.chars().rev())
        .take(128)
        .take_while(|&c| c.is_ascii_alphanumeric() || matches!(c, '一'..='鿿' | ' ' | '\t'))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

impl Engine {
    /// Stateless whole-input candidates, including a literal fallback. Interactive
    /// clients use Session::compose to keep the editable segment and cached prefix.
    pub fn query(&self, raw: &str, context: &str, options: QueryOptions) -> Vec<Candidate> {
        if is_code(raw) {
            return self.decode(raw, &context_tail("", context), options, None);
        }
        let c = Session::default().compose_with(self, raw, context, options);
        let mut rows = c
            .items
            .iter()
            .enumerate()
            .map(|(i, row)| Candidate {
                text: c.text(i),
                parts: c.parts(i),
                kind: row.kind,
                cost: c.prefix_cost + row.cost,
            })
            .collect();
        add_raw(&mut rows, raw);
        rows
    }
}
impl Composition {
    pub fn text(&self, index: usize) -> String {
        self.items
            .get(index)
            .map(|row| format!("{}{}{}", self.prefix, row.text, self.suffix))
            .unwrap_or_default()
    }
    pub fn parts(&self, index: usize) -> Vec<String> {
        self.prefix_parts
            .iter()
            .chain(self.items.get(index).into_iter().flat_map(|r| &r.parts))
            .chain(&self.suffix_parts)
            .cloned()
            .collect()
    }
    pub fn rank(&self, expected: &str) -> Option<usize> {
        let goal = expected
            .strip_prefix(&self.prefix)?
            .strip_suffix(&self.suffix)?;
        self.items
            .iter()
            .position(|r| r.text == goal)
            .map(|n| n + 1)
    }
}

#[derive(Default)]
pub struct Session {
    cache: HashMap<(String, String, bool), Arc<[Candidate]>>,
    version: String,
    memory: HashMap<String, String>,
    pins: HashMap<String, String>,
}

impl Session {
    pub fn set_dictionary(&mut self, words: impl IntoIterator<Item = (String, String)>) {
        self.pins = words
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        self.cache.clear();
    }
    pub fn remember(&mut self, code: &str, text: &str) {
        if !code.is_empty() {
            self.memory.insert(code.to_ascii_lowercase(), text.into());
            self.cache.clear();
        }
    }
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }
    pub fn compose(
        &mut self,
        engine: &Engine,
        raw: &str,
        context: &str,
        correct: bool,
    ) -> Composition {
        self.compose_with(
            engine,
            raw,
            context,
            QueryOptions {
                limit: 19,
                all_singles: true,
                correct,
                ..Default::default()
            },
        )
    }

    fn compose_with(
        &mut self,
        engine: &Engine,
        raw: &str,
        context: &str,
        options: QueryOptions,
    ) -> Composition {
        if self.version != engine.fingerprint {
            self.version.clone_from(&engine.fingerprint);
            self.cache.clear();
        }
        let prev = std::mem::take(&mut self.cache);
        let chunks = split(raw);
        let active = chunks.iter().rposition(|(_, code)| *code);
        let mut result = Composition::default();
        let mut quotes = [false; 2];
        for (i, (s, code)) in chunks.into_iter().enumerate() {
            if !code {
                let text = mark(s, &mut quotes);
                if active.is_some_and(|a| i < a) {
                    result.prefix.push_str(text);
                    result.prefix_parts.push(s.into());
                } else {
                    result.suffix.push_str(text);
                    result.suffix_parts.push(s.into());
                }
                continue;
            }
            let key = (
                s.to_owned(),
                context_tail(&result.prefix, context),
                options.correct,
            );
            let rows = self
                .cache
                .get(&key)
                .or_else(|| prev.get(&key))
                .cloned()
                .unwrap_or_else(|| {
                    let lower = s.to_ascii_lowercase();
                    let mut items = engine.decode(s, &key.1, options, self.memory.get(&lower));
                    if let Some(pin) = self.pins.get(&lower) {
                        items.retain(|r| &r.text != pin);
                        items.insert(
                            0,
                            Candidate {
                                text: pin.clone(),
                                kind: "custom",
                                parts: vec![s.into()],
                                cost: 0.,
                            },
                        );
                    }
                    items.into()
                });
            self.cache.insert(key, rows.clone());
            if Some(i) == active {
                result.code = s.into();
                result.items = rows;
            } else {
                result.prefix.push_str(&rows[0].text);
                result.prefix_cost += rows[0].cost;
                result.prefix_parts.extend(rows[0].parts.iter().cloned());
            }
        }
        if active.is_none() && !raw.is_empty() {
            let kind = if result.suffix == raw { "raw" } else { "exact" };
            result.items = Arc::new([Candidate {
                text: std::mem::take(&mut result.suffix),
                kind,
                parts: std::mem::take(&mut result.suffix_parts),
                cost: 0.,
            }]);
        }
        result
    }
}
