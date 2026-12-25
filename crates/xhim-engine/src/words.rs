use std::{collections::BTreeMap, fs, path::PathBuf, sync::Arc, time::SystemTime};
use xhim_core::{Session, words};

// Each input takes an immutable snapshot. Check the file only on a new
// composition, never on each key or while the candidate list is visible.
#[derive(Default)]
pub(super) struct Dictionary {
    path: Option<PathBuf>,
    stamp: Option<(SystemTime, u64)>,
    entries: Arc<BTreeMap<String, String>>,
}

impl Dictionary {
    pub(super) fn new(root: Option<PathBuf>) -> Self {
        Self {
            path: root.map(|p| p.join("user.tsv")),
            ..Self::default()
        }
    }

    pub(super) fn learn(&mut self, keys: &str, text: &str) -> Option<bool> {
        match words::Dictionary::learn(self.path.as_ref()?, keys, text) {
            Ok(true) => {
                self.stamp = None;
                self.entries = Arc::default();
                Some(true)
            }
            Ok(false) => None,
            Err(_) => Some(false),
        }
    }

    pub(super) fn session(&mut self) -> Session {
        let Some(path) = &self.path else {
            return Session::default();
        };
        let stamp = fs::metadata(path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if stamp != self.stamp {
            self.entries = match stamp {
                None => Arc::default(),
                Some(_) => match words::Dictionary::load(path) {
                    Ok(words) => Arc::new(words.entries),
                    Err(_) => return Session::default(),
                },
            };
            self.stamp = stamp;
        }
        Session::with_dictionary(self.entries.clone())
    }
}
