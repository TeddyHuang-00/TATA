//! Finding submissions that share copied passages.
//!
//! The method is copydetect's (the tool the Python version used): every
//! k-character window of a normalized submission is hashed; two submissions
//! share a passage where their hashes match; similarity is the share of a
//! submission covered by matched passages. Code and prose are compared
//! separately (see [`normalize`]), and passages in the assignment's own
//! instructions or starter code are never counted.

pub mod normalize;

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    ops::Range,
};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::normalize::Normalized;

/// Characters per fingerprinted window (copydetect's noise threshold).
pub const K: usize = 25;
/// A channel shorter than this many covered characters is too small to judge.
pub const MIN_COVERAGE: usize = 60;

/// Fingerprints of one channel of one submission.
#[derive(Debug, Clone, Default)]
pub struct Fingerprints {
    /// Hash → positions (in the normalized string) where it starts.
    positions: HashMap<u64, Vec<usize>>,
    /// Normalized characters covered by at least one kept fingerprint.
    coverage: usize,
    normalized: Normalized,
}

fn kgram_hashes(chars: &[char]) -> Vec<u64> {
    if chars.len() < K {
        return Vec::new();
    }
    chars
        .windows(K)
        .map(|w| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            w.hash(&mut h);
            h.finish()
        })
        .collect()
}

impl Fingerprints {
    /// Fingerprints `normalized`, dropping hashes found in `boilerplate`.
    pub fn new(normalized: Normalized, boilerplate: &HashSet<u64>) -> Self {
        let mut positions: HashMap<u64, Vec<usize>> = HashMap::new();
        for (i, h) in kgram_hashes(&normalized.chars).into_iter().enumerate() {
            if !boilerplate.contains(&h) {
                positions.entry(h).or_default().push(i);
            }
        }
        let mut covered = vec![false; normalized.len()];
        for list in positions.values() {
            for &i in list {
                covered[i..i + K].iter_mut().for_each(|c| *c = true);
            }
        }
        Self {
            coverage: covered.iter().filter(|c| **c).count(),
            positions,
            normalized,
        }
    }

    /// All hashes, for use as boilerplate.
    pub fn hashes(&self) -> impl Iterator<Item = u64> + '_ {
        self.positions.keys().copied()
    }

    pub fn coverage(&self) -> usize {
        self.coverage
    }
}

/// Merged `[start, end)` ranges of normalized positions covered by matches,
/// as copydetect's `get_copied_slices`.
fn copied_slices(mut starts: Vec<usize>) -> Vec<Range<usize>> {
    starts.sort_unstable();
    starts.dedup();
    let mut out: Vec<Range<usize>> = Vec::new();
    for s in starts {
        match out.last_mut() {
            // copydetect starts a new slice when the gap exceeds k - 1.
            Some(last) if s < last.end => last.end = last.end.max(s + K),
            _ => out.push(s..s + K),
        }
    }
    out
}

/// How much of each side of a pair is shared, for one channel.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct ChannelScore {
    /// Share of the first submission found in the second, 0–1.
    pub a: f64,
    /// Share of the second submission found in the first, 0–1.
    pub b: f64,
    /// Matched normalized characters in the first submission.
    pub overlap: usize,
}

impl ChannelScore {
    pub fn max(&self) -> f64 {
        self.a.max(self.b)
    }
}

/// Matched positions of `a` and `b` for one channel.
fn matches(a: &Fingerprints, b: &Fingerprints) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (mut in_a, mut in_b) = (Vec::new(), Vec::new());
    for (h, pa) in &a.positions {
        if let Some(pb) = b.positions.get(h) {
            in_a.extend_from_slice(pa);
            in_b.extend_from_slice(pb);
        }
    }
    (copied_slices(in_a), copied_slices(in_b))
}

fn channel_score(a: &Fingerprints, b: &Fingerprints) -> Option<ChannelScore> {
    if a.coverage < MIN_COVERAGE || b.coverage < MIN_COVERAGE {
        return None;
    }
    let (sa, sb) = matches(a, b);
    let len = |s: &[Range<usize>]| s.iter().map(ExactSizeIterator::len).sum::<usize>();
    #[allow(clippy::cast_precision_loss)]
    let share = |n: usize, cov: usize| (n as f64 / cov as f64).min(1.0);
    Some(ChannelScore {
        a: share(len(&sa), a.coverage),
        b: share(len(&sb), b.coverage),
        overlap: len(&sa),
    })
}

/// One submission, ready to compare.
#[derive(Debug, Clone)]
pub struct Document {
    pub code: Fingerprints,
    pub text: Fingerprints,
}

/// Hashes that belong to the assignment itself (instructions, starter code).
#[derive(Debug, Clone, Default)]
pub struct Boilerplate {
    code: HashSet<u64>,
    text: HashSet<u64>,
}

impl Boilerplate {
    /// Boilerplate from Markdown sources (e.g. converted instructions and a
    /// starter notebook). Their prose and code both count.
    pub fn from_markdown<'a>(sources: impl IntoIterator<Item = &'a str>) -> Self {
        let mut out = Self::default();
        for source in sources {
            let split = normalize::split(source);
            out.code.extend(kgram_hashes(&split.code.chars));
            out.text.extend(kgram_hashes(&split.text.chars));
            // Starter code pasted as plain prose still counts as code.
            let mut as_code = Normalized::default();
            normalize::code(source, 0, &mut as_code);
            out.code.extend(kgram_hashes(&as_code.chars));
        }
        out
    }
}

impl Document {
    pub fn new(markdown: &str, boilerplate: &Boilerplate) -> Self {
        let split = normalize::split(markdown);
        Self {
            code: Fingerprints::new(split.code, &boilerplate.code),
            text: Fingerprints::new(split.text, &boilerplate.text),
        }
    }
}

/// Similarity of one pair of submissions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PairScore {
    pub a: u64,
    pub b: u64,
    /// `None` when either side has too little code to judge.
    pub code: Option<ChannelScore>,
    pub text: Option<ChannelScore>,
}

impl PairScore {
    /// The headline similarity, 0–1: the larger of the two channels, each
    /// taken from the side with more of itself shared.
    pub fn score(&self) -> f64 {
        self.code
            .map_or(0.0, |c| c.max())
            .max(self.text.map_or(0.0, |t| t.max()))
    }
}

/// Compares two documents.
pub fn compare(a_id: u64, a: &Document, b_id: u64, b: &Document) -> PairScore {
    PairScore {
        a: a_id,
        b: b_id,
        code: channel_score(&a.code, &b.code),
        text: channel_score(&a.text, &b.text),
    }
}

/// Every pair of documents, highest score first (in parallel).
pub fn compare_all(docs: &[(u64, Document)]) -> Vec<PairScore> {
    let mut pairs: Vec<PairScore> = (0..docs.len())
        .into_par_iter()
        .flat_map_iter(|i| {
            (i + 1..docs.len()).map(move |j| compare(docs[i].0, &docs[i].1, docs[j].0, &docs[j].1))
        })
        .collect();
    pairs.sort_by(|x, y| {
        y.score()
            .total_cmp(&x.score())
            .then(x.a.cmp(&y.a))
            .then(x.b.cmp(&y.b))
    });
    pairs
}

/// Byte ranges of the original Markdown that match the other submission,
/// for highlighting: `(ranges in a, ranges in b)`.
pub fn matched_spans(a: &Document, b: &Document) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let mut out_a = Vec::new();
    let mut out_b = Vec::new();
    for (fa, fb) in [(&a.code, &b.code), (&a.text, &b.text)] {
        let (sa, sb) = matches(fa, fb);
        out_a.extend(to_bytes(&fa.normalized, &sa));
        out_b.extend(to_bytes(&fb.normalized, &sb));
    }
    (merge(out_a), merge(out_b))
}

fn to_bytes(n: &Normalized, slices: &[Range<usize>]) -> Vec<Range<usize>> {
    slices
        .iter()
        .filter_map(|s| {
            let first = n.origin.get(s.start)?;
            let last = n.origin.get(s.end.min(n.origin.len()).checked_sub(1)?)?;
            Some(first.start..last.end.max(first.start))
        })
        .collect()
}

fn merge(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start <= last.end + 1 => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const ANALYSIS: &str = "import pandas as pd\n\
df = pd.read_csv('penguins.csv')\n\
df = df.dropna(subset=['bill_length_mm', 'bill_depth_mm'])\n\
means = df.groupby('species')['bill_length_mm'].mean()\n\
for species, value in means.items():\n    print(species, round(value, 2))\n";

    fn doc(md: &str) -> Document {
        Document::new(md, &Boilerplate::default())
    }

    fn fenced(code: &str) -> String {
        format!("```python\n{code}```\n")
    }

    #[test]
    fn renamed_copy_is_caught() {
        let renamed = ANALYSIS
            .replace("df", "data")
            .replace("means", "avg")
            .replace("value", "v");
        let s = compare(1, &doc(&fenced(ANALYSIS)), 2, &doc(&fenced(&renamed)));
        let code = s.code.unwrap();
        assert!(code.a > 0.95 && code.b > 0.95, "{code:?}");
        assert!(s.score() > 0.95);
    }

    #[test]
    fn independent_work_scores_low() {
        let other = "import numpy as np\nxs = np.linspace(0, 10, 50)\nys = np.sin(xs) * 3 + 1\n\
                     best = max(zip(ys, xs))\nwhile best[0] > 2:\n    best = (best[0] - 1, best[1])\n";
        let s = compare(1, &doc(&fenced(ANALYSIS)), 2, &doc(&fenced(other)));
        assert!(s.score() < 0.3, "{s:?}");
    }

    #[test]
    fn starter_code_does_not_count() {
        let starter = "import pandas as pd\nimport matplotlib.pyplot as plt\n\
                       df = pd.read_csv('penguins.csv')\ndf = df.dropna()\nprint(df.head())\n";
        let a_code = format!(
            "{starter}means = df.groupby('island').mean()\nplt.bar(means.index, means['body_mass_g'])\n"
        );
        let b_code =
            format!("{starter}for col in df.columns:\n    print(col, df[col].nunique())\n");
        let boiler = Boilerplate::from_markdown([fenced(starter).as_str()]);
        let with = compare(
            1,
            &Document::new(&fenced(&a_code), &boiler),
            2,
            &Document::new(&fenced(&b_code), &boiler),
        )
        .score();
        let without = compare(1, &doc(&fenced(&a_code)), 2, &doc(&fenced(&b_code))).score();
        assert!(without > 0.4, "shared starter looks copied: {without}");
        assert!(with < 0.1, "but not once it is boilerplate: {with}");
    }

    #[test]
    fn copied_prose_and_spans_point_at_the_original_text() {
        let shared = "Accuracy alone is not enough when designing an AI system because the costs of different errors differ widely.";
        let a = format!("My view: {shared} That is my answer.");
        let b = format!("Intro text here. {shared}");
        let (da, db) = (doc(&a), doc(&b));
        let s = compare(1, &da, 2, &db);
        assert!(s.text.unwrap().b > 0.8, "{s:?}");
        let (sa, sb) = matched_spans(&da, &db);
        assert_eq!(sa.len(), 1);
        assert!(a[sa[0].clone()].contains("not enough when designing"));
        assert!(b[sb[0].clone()].starts_with("Accuracy") || b[sb[0].clone()].contains("ccuracy"));
    }

    #[test]
    fn tiny_channels_are_not_judged_and_ranking_is_descending() {
        let s = compare(1, &doc("ok"), 2, &doc("ok"));
        assert_eq!((s.code, s.text), (None, None));
        let docs = vec![
            (1, doc(&fenced(ANALYSIS))),
            (2, doc(&fenced(&ANALYSIS.replace("df", "d")))),
            (
                3,
                doc(
                    "A completely different essay about birds and the migration of geese in autumn across the northern hemisphere.",
                ),
            ),
        ];
        let pairs = compare_all(&docs);
        assert_eq!(pairs.len(), 3);
        assert_eq!((pairs[0].a, pairs[0].b), (1, 2));
        assert!(pairs[0].score() >= pairs[1].score());
    }

    #[test]
    fn slices_merge_like_copydetect() {
        assert_eq!(copied_slices(vec![0, 1, 2, 40]), vec![0..27, 40..65]);
        assert_eq!(copied_slices(vec![0, 25]), vec![0..25, 25..50]);
    }
}
