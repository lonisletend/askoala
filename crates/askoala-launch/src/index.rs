//! Searchable index of applications and commands.

use std::{collections::HashMap, path::PathBuf};

use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use pinyin::ToPinyinMulti;

/// What selecting an entry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A `.desktop` file to launch.
    App(PathBuf),
    /// Another Askoala command.
    Command(String),
    /// Owned by the root source at this position.
    Source(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Stable key, also used for usage history: `app:<desktop id>` or
    /// `command:<command id>`.
    pub key: String,
    pub name: String,
    pub subtitle: Option<String>,
    /// Resolved icon file, or a glyph for commands.
    pub icon: Option<PathBuf>,
    pub glyph: Option<String>,
    /// Searched after the name: generic name, keywords, executable, aliases.
    pub terms: Vec<String>,
    pub target: Target,
}

/// Name matches outrank matches on other fields by this factor.
const NAME_WEIGHT: u32 = 2;
/// Points per unit of frecency; one recent launch ≈ a few characters of match.
const FRECENCY_WEIGHT: f64 = 60.0;
const MAX_RESULTS: usize = 200;

/// Maximum polyphonic pinyin combinations kept per entry name.
const MAX_PINYIN_VARIANTS: usize = 8;

pub struct Index {
    entries: Vec<Entry>,
    /// Precomputed pinyin forms (spaced, compact, initials) for each entry's name.
    name_pinyin: Vec<Vec<String>>,
}

impl Index {
    #[must_use]
    pub fn new(mut entries: Vec<Entry>) -> Self {
        entries.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.key.cmp(&b.key))
        });
        let name_pinyin = entries
            .iter()
            .map(|entry| pinyin_forms(&entry.name))
            .collect();
        Self {
            entries,
            name_pinyin,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Desktop file of the application with `key`.
    #[must_use]
    pub fn app_path(&self, key: &str) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|entry| entry.key == key)
            .and_then(|entry| match &entry.target {
                Target::App(path) => Some(path.clone()),
                Target::Command(_) | Target::Source(_) => None,
            })
    }

    /// Best matches for `query`, highest first. An empty query lists entries
    /// by frecency, then by name. Ties are broken by name and key, so the
    /// order is deterministic.
    #[must_use]
    pub fn search(&self, query: &str, frecency: &HashMap<String, f64>) -> Vec<&Entry> {
        self.search_scored(query, frecency)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect()
    }

    /// [`Self::search`] with each result's score, for merging indexes.
    #[must_use]
    pub fn search_scored(
        &self,
        query: &str,
        frecency: &HashMap<String, f64>,
    ) -> Vec<(f64, &Entry)> {
        let boost = |entry: &Entry| frecency.get(&entry.key).copied().unwrap_or(0.0);
        let query = query.trim();
        if query.is_empty() {
            let mut ranked: Vec<(f64, usize)> = self
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| (boost(entry), index))
                .collect();
            // Entries are already name-sorted; a stable sort keeps that for ties.
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            return ranked
                .into_iter()
                .take(MAX_RESULTS)
                .map(|(score, index)| (score, &self.entries[index]))
                .collect();
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut buffer = Vec::new();
        let mut score = |text: &str| pattern.score(Utf32Str::new(text, &mut buffer), &mut matcher);

        let mut ranked: Vec<(f64, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let by_name = score(&entry.name)
                    .max(
                        self.name_pinyin[index]
                            .iter()
                            .filter_map(|pinyin| score(pinyin))
                            .max(),
                    )
                    .map(|points| points * NAME_WEIGHT);
                let by_term = entry.terms.iter().filter_map(|term| score(term)).max();
                let best = by_name.max(by_term)?;
                Some((f64::from(best) + boost(entry) * FRECENCY_WEIGHT, index))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked
            .into_iter()
            .take(MAX_RESULTS)
            .map(|(score, index)| (score, &self.entries[index]))
            .collect()
    }
}

/// Generates spaced full pinyin, compact full pinyin, and initials for names
/// containing Chinese characters. Returns an empty vec for non-Chinese names.
fn pinyin_forms(name: &str) -> Vec<String> {
    let mut has_han = false;
    // Each token is either a list of distinct syllable readings for one Han
    // character, or a literal non-Han character run.
    let mut tokens: Vec<Vec<String>> = Vec::new();
    let mut literal = String::new();

    for ch in name.chars() {
        if let Some(multi) = ch.to_pinyin_multi() {
            has_han = true;
            if !literal.is_empty() {
                tokens.push(vec![std::mem::take(&mut literal)]);
            }
            let mut readings: Vec<String> = Vec::new();
            for reading in multi {
                let plain = reading.plain();
                if !readings.iter().any(|existing| existing == plain) {
                    readings.push(plain.to_owned());
                }
            }
            if !readings.is_empty() {
                tokens.push(readings);
            }
        } else if ch.is_whitespace() {
            if !literal.is_empty() {
                tokens.push(vec![std::mem::take(&mut literal)]);
            }
        } else {
            literal.push(ch);
        }
    }
    if !literal.is_empty() {
        tokens.push(vec![literal]);
    }
    if !has_han {
        return Vec::new();
    }

    // Expand polyphonic readings up to MAX_PINYIN_VARIANTS combinations.
    let mut sequences: Vec<Vec<&str>> = vec![Vec::with_capacity(tokens.len())];
    for choices in &tokens {
        let mut next = Vec::new();
        'expand: for seq in &sequences {
            for choice in choices {
                let mut combined = seq.clone();
                combined.push(choice.as_str());
                next.push(combined);
                if next.len() >= MAX_PINYIN_VARIANTS {
                    break 'expand;
                }
            }
        }
        sequences = next;
    }

    let mut forms = Vec::new();
    let mut push_unique = |form: String| {
        if !form.is_empty() && !forms.contains(&form) {
            forms.push(form);
        }
    };
    for seq in &sequences {
        push_unique(seq.join(" "));
        push_unique(seq.concat());
        let initials: String = seq.iter().filter_map(|part| part.chars().next()).collect();
        push_unique(initials);
    }
    forms
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Entry, Index, Target};

    fn app(name: &str, terms: &[&str]) -> Entry {
        Entry {
            key: format!("app:{name}"),
            name: name.to_owned(),
            subtitle: None,
            icon: None,
            glyph: None,
            terms: terms.iter().map(|term| (*term).to_owned()).collect(),
            target: Target::App(format!("/{name}.desktop").into()),
        }
    }

    fn names(results: &[&Entry]) -> Vec<String> {
        results.iter().map(|entry| entry.name.clone()).collect()
    }

    fn index() -> Index {
        Index::new(vec![
            app("Firefox", &["Web Browser", "firefox"]),
            app("Files", &["File Manager", "nautilus"]),
            app("Terminal", &["ptyxis", "shell", "console"]),
            app("Text Editor", &["gnome-text-editor"]),
            app("Visual Studio Code", &["code", "editor"]),
            app("文本编辑器", &["text"]),
        ])
    }

    #[test]
    fn name_matches_rank_above_term_matches() {
        let index = index();
        let results = index.search("te", &HashMap::new());
        let names = names(&results);
        let terminal = names.iter().position(|name| name == "Terminal").unwrap();
        let code = names
            .iter()
            .position(|name| name == "Visual Studio Code")
            .unwrap();
        assert!(terminal < code, "{names:?}");
    }

    #[test]
    fn matches_terms_fuzzily_and_cjk() {
        let index = index();
        assert_eq!(
            names(&index.search("code", &HashMap::new()))[0],
            "Visual Studio Code"
        );
        assert_eq!(names(&index.search("nautil", &HashMap::new())), ["Files"]);
        assert_eq!(names(&index.search("ffx", &HashMap::new()))[0], "Firefox");
        assert_eq!(
            names(&index.search("编辑", &HashMap::new())),
            ["文本编辑器"]
        );
        assert!(index.search("zzzz", &HashMap::new()).is_empty());
    }

    #[test]
    fn matches_chinese_names_by_pinyin_and_initials() {
        let index = Index::new(vec![
            app("终端", &["ptyxis"]),
            app("计算器", &["calculator"]),
            app("音乐", &["music"]),
            app("GNOME 设置", &["settings"]),
        ]);
        assert_eq!(
            names(&index.search("zhongduan", &HashMap::new()))[0],
            "终端"
        );
        assert_eq!(names(&index.search("zd", &HashMap::new()))[0], "终端");
        assert_eq!(
            names(&index.search("jisuanqi", &HashMap::new()))[0],
            "计算器"
        );
        assert_eq!(names(&index.search("jsq", &HashMap::new()))[0], "计算器");
        // Polyphonic character: 乐 -> yue / le.
        assert_eq!(names(&index.search("yinyue", &HashMap::new()))[0], "音乐");
        assert_eq!(names(&index.search("yy", &HashMap::new()))[0], "音乐");
        // Mixed English + Chinese.
        assert_eq!(
            names(&index.search("shezhi", &HashMap::new()))[0],
            "GNOME 设置"
        );
        assert_eq!(
            names(&index.search("gnomesz", &HashMap::new()))[0],
            "GNOME 设置"
        );
    }

    #[test]
    fn frecency_reorders_close_matches_and_empty_query() {
        let index = index();
        let plain = names(&index.search("f", &HashMap::new()));
        let mut frecency = HashMap::new();
        frecency.insert("app:Files".to_owned(), 3.0);
        let boosted = names(&index.search("f", &frecency));
        assert_eq!(boosted[0], "Files", "plain order was {plain:?}");

        assert_eq!(
            names(&index.search("", &frecency)),
            [
                "Files",
                "Firefox",
                "Terminal",
                "Text Editor",
                "Visual Studio Code",
                "文本编辑器"
            ]
        );
    }

    #[test]
    fn ordering_is_deterministic_for_ties() {
        let index = Index::new(vec![app("Beta", &[]), app("alpha", &[]), app("Gamma", &[])]);
        for _ in 0..5 {
            assert_eq!(
                names(&index.search("", &HashMap::new())),
                ["alpha", "Beta", "Gamma"]
            );
        }
    }
}
