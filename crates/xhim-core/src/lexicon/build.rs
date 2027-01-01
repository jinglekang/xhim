//! Compiled into the export tool only. Preserve input order for equal-cost paths.
use super::*;
use std::collections::{BTreeMap, HashSet};

#[derive(Deserialize)]
struct Source {
    cn: IndexMap<String, Vec<Word>>,
    en: IndexMap<String, Word>,
    aliases: IndexMap<String, Word>,
    bridges: IndexSet<String>,
    variants: IndexMap<String, Vec<Word>>,
    #[serde(rename = "caseHints")]
    hints: IndexMap<String, IndexMap<String, String>>,
    pinned: IndexSet<String>,
    technical: crate::language::Technical,
}

type Lists = BTreeMap<String, Vec<u32>>;

impl Table {
    fn build(lists: Lists) -> Result<Self> {
        let mut keys = String::new();
        let mut ids = Vec::new();
        let mut starts = vec![(0, 0)];
        for (key, rows) in lists {
            keys.push_str(&key);
            ids.extend(rows);
            starts.push((keys.len().try_into()?, ids.len().try_into()?));
        }
        Ok(Self { keys, starts, ids })
    }
}

#[derive(Default)]
struct Builder {
    pool: Pool,
    costs: HashMap<u64, u32>,
}

impl Builder {
    fn add(&mut self, word: &str, cost: f64) -> Result<u32> {
        let id = self.pool.rows.len().try_into()?;
        let next = self.pool.costs.len().try_into()?;
        let cost_id = self.costs.entry(cost.to_bits()).or_insert_with(|| {
            self.pool.costs.push(cost);
            next
        });
        self.pool.text.push_str(word);
        self.pool
            .rows
            .push((self.pool.text.len().try_into()?, *cost_id));
        Ok(id)
    }
}

/// Compile the expanded training dictionary into the runtime search index.
pub fn compile_lexicon(data: &[u8]) -> Result<Vec<u8>> {
    let source: Source = serde_json::from_slice(data)?;
    let mut words = Builder::default();
    let mut cn = Lists::new();
    let mut short = Lists::new();
    let mut english = Lists::new();
    let mut endings = IndexMap::<char, Vec<Ending>>::new();
    let mut max_cn_keys = 0;
    for (group, (k, v)) in source.cn.iter().enumerate() {
        ensure!(
            k.is_ascii()
                && !k.is_empty()
                && k.len().is_multiple_of(2)
                && !v.is_empty()
                && v.iter()
                    .all(|(w, c)| w.chars().count() * 2 == k.len() && c.is_finite()),
            "Invalid Chinese key"
        );
        max_cn_keys = max_cn_keys.max(k.len());
        let ids = v
            .iter()
            .map(|(s, c)| words.add(s, *c))
            .collect::<Result<Vec<_>>>()?;
        if k.len() == 2 {
            short
                .entry(k[..1].into())
                .or_default()
                .extend(ids.iter().take(16));
        } else {
            let start = if k.len() >= LONG_WORD_KEYS {
                4
            } else {
                k.len() - 2
            };
            for &keys in k.as_bytes()[start..].as_chunks::<2>().0 {
                for (slot, (word, _)) in v.iter().enumerate() {
                    let first = word.chars().next().unwrap();
                    endings.entry(first).or_default().push(Ending {
                        keys,
                        group: group.try_into()?,
                        slot: slot.try_into()?,
                    });
                }
            }
        }
        if (4..=12).contains(&k.len()) {
            short
                .entry(k.chars().step_by(2).collect())
                .or_default()
                .extend(ids.iter().take(4));
        }
        cn.insert(k.clone(), ids);
    }
    // Sort completions in source order before remapping groups to sorted keys.
    let cn = Table::build(cn)?;
    let mut remap = vec![0; cn.len()];
    for i in 0..cn.len() {
        remap[source.cn.get_index_of(cn.group(i).0).unwrap()] = i.try_into()?;
    }
    for group in endings.values_mut() {
        group.sort_unstable();
        group.dedup();
        for e in group {
            e.group = remap[e.group as usize];
        }
    }
    let mut conflicts: Vec<_> = source.reading_conflicts().into_iter().collect();
    conflicts.sort_unstable();
    let mut acronym_bonus = IndexMap::new();
    for (k, (word, count)) in &source.en {
        ensure!(
            k.is_ascii() && !k.is_empty() && *count > 0. && word.to_ascii_lowercase() == *k,
            "Invalid English entry"
        );
        // Ambiguous acronyms share the same frequency scale with Chinese.
        if k.len() == 2 && *count >= 1600. && word.bytes().all(|b| b.is_ascii_uppercase()) {
            let han: f64 = source
                .cn
                .get(k)
                .into_iter()
                .flatten()
                .map(|(_, cost)| FREQUENCY_SCALE * (-cost).exp())
                .sum();
            let bonus = (6.5 - (han / count).ln_1p()).max(0.);
            if bonus > 0. {
                acronym_bonus.insert(word.clone(), bonus);
            }
        }
        if k.len() > 2 && (*count >= 100. || source.pinned.contains(k)) {
            let id = words.add(word, (FREQUENCY_SCALE / count).ln())?;
            for j in 2..k.len() {
                english.entry(k[..j].into()).or_default().push(id);
            }
        }
    }
    for (lists, limit) in [(&mut short, 20), (&mut english, 4)] {
        for rows in lists.values_mut() {
            rows.sort_by(|&a, &b| words.pool.get(a).1.total_cmp(&words.pool.get(b).1));
            rows.truncate(limit);
        }
    }
    let lex = Lexicon {
        pool: words.pool,
        cn,
        max_cn_keys,
        conflicts,
        endings,
        letters: source.train_spelling(),
        en: source.en,
        aliases: source.aliases,
        bridges: source.bridges,
        variants: source.variants,
        hints: source.hints,
        pinned: source.pinned,
        technical: source.technical,
        acronym_bonus,
        short: Table::build(short)?,
        english: Table::build(english)?,
    };
    lex.validate()?;
    postcard::to_extend(&lex, HEADER.to_vec())
        .map_err(|e| anyhow::anyhow!("Cannot encode lexicon: {e}"))
}

impl Source {
    // Character trigrams cost one small table. Count each distinct English
    // spelling once so frequent acronyms do not dominate unfamiliar names.
    fn train_spelling(&self) -> Vec<f64> {
        let mut letters = vec![0.25; LETTERS * LETTERS * LETTERS];
        for word in self
            .en
            .keys()
            .filter(|s| s.len() >= 4 && s.bytes().all(|b| b.is_ascii_lowercase()))
        {
            let mut state = 0;
            for b in word.bytes().map(|b| usize::from(b - b'a' + 1)).chain([0]) {
                letters[state * LETTERS + b] += 1.;
                state = state % LETTERS * LETTERS + b;
            }
        }
        for chunk in letters.chunks_mut(LETTERS) {
            let total: f64 = chunk.iter().sum();
            for count in chunk {
                *count = (total / *count).ln();
            }
        }
        letters
    }

    // A character can have a valid reading in isolation that is unlikely
    // inside a known word. Index only mismatches reachable by single edges.
    fn reading_conflicts(&self) -> HashSet<Reading> {
        let mut singles = HashMap::<char, Vec<[u8; 2]>>::new();
        for code in self.cn.keys().filter(|code| code.len() == 2) {
            let key = code.as_bytes().try_into().unwrap();
            for (word, _) in self.cn[code].iter().take(32) {
                singles
                    .entry(word.chars().next().unwrap())
                    .or_default()
                    .push(key);
            }
        }
        let mut conflicts = HashSet::new();
        for (code, words) in &self.cn {
            if code.len() != 4 {
                continue;
            }
            for (word, _) in words {
                let mut chars = word.chars();
                let pair = [chars.next().unwrap(), chars.next().unwrap()];
                let (Some(left), Some(right)) = (singles.get(&pair[0]), singles.get(&pair[1]))
                else {
                    continue;
                };
                for &[a, b] in left {
                    for &[c, d] in right {
                        if [a, b, c, d] != code.as_bytes() {
                            conflicts.insert((pair, [a, b, c, d]));
                        }
                    }
                }
            }
        }
        // A second dictionary reading, even in a longer phrase or name,
        // is sufficient to protect the pair. This must be order independent.
        for (code, words) in &self.cn {
            for (word, _) in words {
                let mut chars = word.chars();
                let mut left = chars.next().unwrap();
                for (right, keys) in chars.zip(code.as_bytes().windows(4).step_by(2)) {
                    conflicts.remove(&([left, right], keys.try_into().unwrap()));
                    left = right;
                }
            }
        }
        conflicts
    }
}
