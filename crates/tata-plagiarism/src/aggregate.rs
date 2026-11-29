//! Repeat overlap across assignments: is a pair (or a student) unusually
//! similar again and again, beyond what one assignment's noise explains?
//!
//! The statistics are those of `plagiarism_aggregate.py`:
//!
//! - **Pairs.** Within each assignment, similarities are logit-transformed
//!   (clamped to `[floor, cap]`) and z-scored against that assignment's
//!   distribution. A pair's z-scores over the assignments both handed in are
//!   combined with Stouffer's method (Σz / √n) and flagged when the one-sided
//!   p-value is below `pairwise_alpha`.
//! - **Students.** Each student's best match per assignment is scored against a
//!   Gumbel distribution fitted to all students' best matches (the distribution
//!   of maxima), converted to a z-score, and combined the same way, flagged
//!   below `individual_alpha`.
//!
//! Unlike the Python version, flags use the Benjamini–Hochberg procedure: with
//! ~1,500 pairs per course, a plain α = 0.01 flags ~15 pairs by chance alone.
//! Here a flag means the pair stands out at false-discovery rate α.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use statrs::distribution::{ContinuousCDF, Normal};

/// All pair similarities (0–1) of one assignment.
#[derive(Clone, Debug)]
pub struct AssignmentPairs {
    pub assignment: u64,
    pub pairs: Vec<(u64, u64, f64)>,
}

/// Tuning, from `[plagiarism]` settings.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub score_floor: f64,
    pub score_cap: f64,
    pub pairwise_alpha: f64,
    pub individual_alpha: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            score_floor: 0.001,
            score_cap: 0.999,
            pairwise_alpha: 0.01,
            individual_alpha: 0.01,
        }
    }
}

/// A pair's similarity in one assignment.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct PairInAssignment {
    pub assignment: u64,
    /// Raw similarity, 0–1.
    pub similarity: f64,
    pub z: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PairAggregate {
    pub a: u64,
    pub b: u64,
    pub combined_z: f64,
    /// One-sided p-value of the combined z.
    pub p_value: f64,
    pub flagged: bool,
    pub assignments: Vec<PairInAssignment>,
}

/// A student's best match in one assignment.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StudentInAssignment {
    pub assignment: u64,
    /// Highest similarity with anyone, 0–1.
    pub best: f64,
    /// Who that best match was with (ties included).
    pub with: Vec<u64>,
    pub z: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StudentAggregate {
    pub student: u64,
    pub combined_z: f64,
    pub p_value: f64,
    pub flagged: bool,
    pub assignments: Vec<StudentInAssignment>,
}

fn normal() -> Normal {
    Normal::standard()
}

fn upper_p(z: f64) -> f64 {
    normal().sf(z)
}

fn population_std(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt()
}

fn mean(values: &[f64]) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let n = values.len().max(1) as f64;
    values.iter().sum::<f64>() / n
}

fn logit(score: f64, cfg: &Config) -> f64 {
    let p = score.clamp(cfg.score_floor, cfg.score_cap);
    (p / (1.0 - p)).ln()
}

fn key(a: u64, b: u64) -> (u64, u64) {
    (a.min(b), a.max(b))
}

/// Pairwise and per-student aggregates, most suspicious first.
pub fn aggregate(
    inputs: &[AssignmentPairs],
    cfg: &Config,
) -> (Vec<PairAggregate>, Vec<StudentAggregate>) {
    (pairs(inputs, cfg), students(inputs, cfg))
}

fn pairs(inputs: &[AssignmentPairs], cfg: &Config) -> Vec<PairAggregate> {
    let mut history: BTreeMap<(u64, u64), Vec<PairInAssignment>> = BTreeMap::new();
    for assignment in inputs {
        // Best score per pair (duplicate rows keep the highest).
        let mut best: HashMap<(u64, u64), f64> = HashMap::new();
        for &(a, b, s) in &assignment.pairs {
            let e = best.entry(key(a, b)).or_insert(s);
            *e = e.max(s);
        }
        let logits: Vec<f64> = best.values().map(|s| logit(*s, cfg)).collect();
        let (mu, sd) = (mean(&logits), population_std(&logits));
        for (pair, similarity) in best {
            let z = if sd <= 1e-12 {
                0.0
            } else {
                (logit(similarity, cfg) - mu) / sd
            };
            history.entry(pair).or_default().push(PairInAssignment {
                assignment: assignment.assignment,
                similarity,
                z,
            });
        }
    }
    let mut out: Vec<PairAggregate> = history
        .into_iter()
        .map(|((a, b), mut assignments)| {
            assignments.sort_by_key(|x| x.assignment);
            let combined_z = stouffer(assignments.iter().map(|x| x.z));
            let p_value = upper_p(combined_z);
            PairAggregate {
                a,
                b,
                combined_z,
                p_value,
                flagged: false,
                assignments,
            }
        })
        .collect();
    let p_values: Vec<f64> = out.iter().map(|p| p.p_value).collect();
    for (pair, flag) in out
        .iter_mut()
        .zip(benjamini_hochberg(&p_values, cfg.pairwise_alpha))
    {
        pair.flagged = flag;
    }
    out.sort_by(|x, y| {
        y.combined_z
            .total_cmp(&x.combined_z)
            .then(y.assignments.len().cmp(&x.assignments.len()))
    });
    out
}

/// Benjamini–Hochberg: which of `p_values` are discoveries at rate `alpha`.
fn benjamini_hochberg(p_values: &[f64], alpha: f64) -> Vec<bool> {
    let mut order: Vec<usize> = (0..p_values.len()).collect();
    order.sort_by(|&a, &b| p_values[a].total_cmp(&p_values[b]));
    #[allow(clippy::cast_precision_loss)]
    let m = p_values.len() as f64;
    let mut cutoff = None;
    for (rank, &i) in order.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let limit = alpha * (rank + 1) as f64 / m;
        if p_values[i] <= limit {
            cutoff = Some(rank);
        }
    }
    let mut flags = vec![false; p_values.len()];
    if let Some(last) = cutoff {
        for &i in &order[..=last] {
            flags[i] = true;
        }
    }
    flags
}

fn stouffer(zs: impl ExactSizeIterator<Item = f64>) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let n = zs.len().max(1) as f64;
    zs.sum::<f64>() / n.sqrt()
}

/// Location and scale of a Gumbel fitted by the method of moments.
fn fit_gumbel(values: &[f64]) -> (f64, f64) {
    const SQRT6_OVER_PI: f64 = 0.779_696_801_233_676;
    let scale = (population_std(values) * SQRT6_OVER_PI).max(1e-9);
    (
        std::f64::consts::EULER_GAMMA.mul_add(-scale, mean(values)),
        scale,
    )
}

fn students(inputs: &[AssignmentPairs], cfg: &Config) -> Vec<StudentAggregate> {
    const P_MIN: f64 = 1e-15;
    let mut history: BTreeMap<u64, Vec<StudentInAssignment>> = BTreeMap::new();
    for assignment in inputs {
        let mut best: HashMap<u64, f64> = HashMap::new();
        for &(a, b, s) in &assignment.pairs {
            for student in [a, b] {
                let e = best.entry(student).or_insert(s);
                *e = e.max(s);
            }
        }
        if best.is_empty() {
            continue;
        }
        // Python fits percentages; z-scores are scale-free, so 0–1 gives the
        // same.
        let maxima: Vec<f64> = best.values().copied().collect();
        let (location, scale) = fit_gumbel(&maxima);
        for (&student, &top) in &best {
            let cdf = (-(-(top - location) / scale).exp())
                .exp()
                .clamp(P_MIN, 1.0 - P_MIN);
            let p = (1.0 - cdf).clamp(P_MIN, 1.0 - P_MIN);
            let z = normal().inverse_cdf(1.0 - p);
            let mut with: Vec<u64> = assignment
                .pairs
                .iter()
                .filter(|(_, _, s)| (s - top).abs() < 1e-9)
                .filter_map(|&(a, b, _)| match student {
                    s if s == a => Some(b),
                    s if s == b => Some(a),
                    _ => None,
                })
                .collect();
            with.sort_unstable();
            with.dedup();
            history
                .entry(student)
                .or_default()
                .push(StudentInAssignment {
                    assignment: assignment.assignment,
                    best: top,
                    with,
                    z,
                });
        }
    }
    let mut out: Vec<StudentAggregate> = history
        .into_iter()
        .map(|(student, mut assignments)| {
            assignments.sort_by_key(|x| x.assignment);
            let combined_z = stouffer(assignments.iter().map(|x| x.z));
            let p_value = upper_p(combined_z);
            StudentAggregate {
                student,
                combined_z,
                p_value,
                flagged: false,
                assignments,
            }
        })
        .collect();
    let p_values: Vec<f64> = out.iter().map(|s| s.p_value).collect();
    for (student, flag) in out
        .iter_mut()
        .zip(benjamini_hochberg(&p_values, cfg.individual_alpha))
    {
        student.flagged = flag;
    }
    out.sort_by(|x, y| {
        y.combined_z
            .total_cmp(&x.combined_z)
            .then(y.assignments.len().cmp(&x.assignments.len()))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Six students; students 1 and 2 overlap heavily in every assignment.
    fn course(assignments: u64) -> Vec<AssignmentPairs> {
        (0..assignments)
            .map(|n| {
                let mut pairs = Vec::new();
                for a in 1..=6u64 {
                    for b in a + 1..=6 {
                        // Ordinary overlap varies a little per pair and
                        // assignment.
                        #[allow(clippy::cast_precision_loss)]
                        let noise = 0.03f64.mul_add(((a * 7 + b * 3 + n * 5) % 5) as f64, 0.05);
                        let s = if (a, b) == (1, 2) { 0.7 } else { noise };
                        pairs.push((a, b, s));
                    }
                }
                AssignmentPairs {
                    assignment: 100 + n,
                    pairs,
                }
            })
            .collect()
    }

    #[test]
    fn repeat_pair_is_flagged_first() {
        let (pairs, students) = aggregate(&course(4), &Config::default());
        assert_eq!((pairs[0].a, pairs[0].b), (1, 2));
        assert!(pairs[0].flagged, "{:?}", pairs[0]);
        assert_eq!(pairs[0].assignments.len(), 4);
        assert!(pairs.iter().skip(1).all(|p| !p.flagged));
        // Six students are too few to flag individuals after FDR correction,
        // but the two who copy must still rank first.
        assert!(students[..2].iter().all(|s| s.student <= 2), "{students:?}");
        assert!(students[0].combined_z > students[2].combined_z + 3.0);
        assert_eq!(students[0].assignments[0].with.len(), 1);
    }

    #[test]
    fn one_assignment_alone_is_weaker_evidence() {
        let (one, _) = aggregate(&course(1), &Config::default());
        let (four, _) = aggregate(&course(4), &Config::default());
        assert!(
            four[0].combined_z > one[0].combined_z * 1.9,
            "√4 = 2× stronger"
        );
    }

    #[test]
    fn false_discovery_rate_control() {
        assert_eq!(
            benjamini_hochberg(&[0.001, 0.008, 0.039, 0.041, 0.6], 0.05),
            [true, true, false, false, false]
        );
        // 1,000 null p-values near 0.005 would all pass α = 0.01 uncorrected.
        let nulls = vec![0.005; 1000];
        assert!(
            benjamini_hochberg(&nulls, 0.01).iter().all(|f| *f),
            "equal p's all pass BH at rank m"
        );
        let spread: Vec<f64> = (1..=1000).map(|i| f64::from(i) / 1000.0).collect();
        assert_eq!(
            benjamini_hochberg(&spread, 0.01)
                .iter()
                .filter(|f| **f)
                .count(),
            0
        );
    }

    #[test]
    fn statistics_helpers() {
        assert!((upper_p(0.0) - 0.5).abs() < 1e-12);
        assert!((stouffer([1.0, 1.0, 1.0, 1.0].into_iter()) - 2.0).abs() < 1e-12);
        assert_eq!(population_std(&[1.0]), 0.0);
        let cfg = Config::default();
        assert!(logit(0.0, &cfg) < -6.0 && logit(1.0, &cfg) > 6.0, "clamped");
    }
}
