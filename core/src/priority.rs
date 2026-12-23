use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const FEATURE_VERSION: u32 = 1;
pub const MODEL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriorityFeatures {
    pub unread: bool,
    pub age_days: Option<u32>,
    pub sender_opened_messages: u32,
    pub sender_positive_messages: u32,
    pub sender_negative_messages: u32,
    /// Latest explicit feedback on this entry: -1, 0, or 1.
    pub direct_feedback: i8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreReason {
    pub code: String,
    pub points: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriorityScore {
    pub feature_version: u32,
    pub model_version: u32,
    pub score: i32,
    pub reasons: Vec<ScoreReason>,
}

pub fn score(features: &PriorityFeatures) -> PriorityScore {
    let mut reasons = Vec::new();
    if features.unread {
        add(&mut reasons, "unread", 18);
    }
    match features.age_days {
        Some(0 | 1) => add(&mut reasons, "recent_48h", 10),
        Some(2..=7) => add(&mut reasons, "recent_week", 4),
        _ => {}
    }
    let opened = features.sender_opened_messages.min(3) as i32;
    if opened > 0 {
        add(&mut reasons, "sender_opened_before", opened * 4);
    }
    let positive = features.sender_positive_messages.min(3) as i32;
    if positive > 0 {
        add(&mut reasons, "sender_positive_feedback", positive * 6);
    }
    let negative = features.sender_negative_messages.min(3) as i32;
    if negative > 0 {
        add(&mut reasons, "sender_negative_feedback", negative * -8);
    }
    match features.direct_feedback {
        1 => add(&mut reasons, "explicit_priority_up", 40),
        -1 => add(&mut reasons, "explicit_priority_down", -40),
        _ => {}
    }
    let total = reasons.iter().map(|reason| reason.points).sum();
    PriorityScore {
        feature_version: FEATURE_VERSION,
        model_version: MODEL_VERSION,
        score: total,
        reasons,
    }
}

fn add(reasons: &mut Vec<ScoreReason>, code: &str, points: i32) {
    reasons.push(ScoreReason {
        code: code.to_owned(),
        points,
    });
}

/// A stable sender key for v1. Display names are ignored when an address is present.
pub fn sender_key(sender: &str) -> String {
    let trimmed = sender.trim();
    let address = trimmed
        .rsplit_once('<')
        .and_then(|(_, tail)| tail.strip_suffix('>'))
        .unwrap_or(trimmed)
        .trim();
    if address.contains('@') && !address.chars().any(char::is_whitespace) {
        address.to_ascii_lowercase()
    } else {
        String::new()
    }
}

#[derive(Debug, Deserialize)]
pub struct EvaluationFixture {
    pub cutoff: usize,
    pub cases: Vec<EvaluationCase>,
}

#[derive(Debug, Deserialize)]
pub struct EvaluationCase {
    pub id: String,
    pub internal_date: i64,
    pub relevant: bool,
    pub features: PriorityFeatures,
}

#[derive(Debug, Serialize)]
pub struct EvaluationMetrics {
    pub relevant_in_top_k: usize,
    pub total_relevant: usize,
    pub recall_at_k: f64,
    pub precision_at_k: f64,
    pub missed_relevant_ids: Vec<String>,
    pub missed_relevant: Vec<MissedRelevant>,
}

#[derive(Debug, Serialize)]
pub struct MissedRelevant {
    pub id: String,
    pub rank: usize,
    pub score: i32,
    pub reasons: Vec<ScoreReason>,
}

#[derive(Debug, Serialize)]
pub struct EvaluationReport {
    pub feature_version: u32,
    pub model_version: u32,
    pub cutoff: usize,
    pub case_count: usize,
    pub priority: EvaluationMetrics,
    pub chronological: EvaluationMetrics,
    pub priority_top_ids: Vec<String>,
    pub chronological_top_ids: Vec<String>,
}

pub fn evaluate(fixture: &EvaluationFixture) -> Result<EvaluationReport, String> {
    if fixture.cases.is_empty() || fixture.cutoff == 0 || fixture.cutoff > fixture.cases.len() {
        return Err("invalid evaluation cutoff or empty cases".into());
    }
    let mut ids = HashSet::new();
    for case in &fixture.cases {
        if case.id.is_empty() || !ids.insert(&case.id) {
            return Err("evaluation case IDs must be nonempty and unique".into());
        }
        if !(-1..=1).contains(&case.features.direct_feedback) {
            return Err("direct_feedback must be -1, 0, or 1".into());
        }
    }
    let mut priority: Vec<&EvaluationCase> = fixture.cases.iter().collect();
    priority.sort_by(|left, right| {
        score(&right.features)
            .score
            .cmp(&score(&left.features).score)
            .then_with(|| right.internal_date.cmp(&left.internal_date))
            .then_with(|| right.id.cmp(&left.id))
    });
    let mut chronological: Vec<&EvaluationCase> = fixture.cases.iter().collect();
    chronological.sort_by(|left, right| {
        right
            .internal_date
            .cmp(&left.internal_date)
            .then_with(|| right.id.cmp(&left.id))
    });
    let metrics = |ranking: &[&EvaluationCase]| {
        let selected: HashSet<&str> = ranking
            .iter()
            .take(fixture.cutoff)
            .map(|case| case.id.as_str())
            .collect();
        let total_relevant = fixture.cases.iter().filter(|case| case.relevant).count();
        let relevant_in_top_k = ranking
            .iter()
            .take(fixture.cutoff)
            .filter(|case| case.relevant)
            .count();
        EvaluationMetrics {
            relevant_in_top_k,
            total_relevant,
            recall_at_k: if total_relevant == 0 {
                0.0
            } else {
                relevant_in_top_k as f64 / total_relevant as f64
            },
            precision_at_k: relevant_in_top_k as f64 / fixture.cutoff as f64,
            missed_relevant_ids: fixture
                .cases
                .iter()
                .filter(|case| case.relevant && !selected.contains(case.id.as_str()))
                .map(|case| case.id.clone())
                .collect(),
            missed_relevant: ranking
                .iter()
                .enumerate()
                .filter(|(_, case)| case.relevant && !selected.contains(case.id.as_str()))
                .map(|(rank, case)| {
                    let result = score(&case.features);
                    MissedRelevant {
                        id: case.id.clone(),
                        rank: rank + 1,
                        score: result.score,
                        reasons: result.reasons,
                    }
                })
                .collect(),
        }
    };
    Ok(EvaluationReport {
        feature_version: FEATURE_VERSION,
        model_version: MODEL_VERSION,
        cutoff: fixture.cutoff,
        case_count: fixture.cases.len(),
        priority: metrics(&priority),
        chronological: metrics(&chronological),
        priority_top_ids: priority
            .iter()
            .take(fixture.cutoff)
            .map(|case| case.id.clone())
            .collect(),
        chronological_top_ids: chronological
            .iter()
            .take(fixture.cutoff)
            .map(|case| case.id.clone())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_reasons_sum_and_explicit_feedback_dominates() {
        let features = PriorityFeatures {
            unread: true,
            age_days: Some(0),
            sender_opened_messages: 9,
            sender_positive_messages: 1,
            sender_negative_messages: 0,
            direct_feedback: -1,
        };
        let result = score(&features);
        assert_eq!(result.score, 18 + 10 + 12 + 6 - 40);
        assert_eq!(
            result
                .reasons
                .iter()
                .map(|reason| reason.points)
                .sum::<i32>(),
            result.score
        );
        assert!(
            result
                .reasons
                .iter()
                .any(|reason| reason.code == "explicit_priority_down")
        );
    }

    #[test]
    fn display_name_does_not_split_sender_history() {
        assert_eq!(sender_key("Ada <ADA@example.test>"), "ada@example.test");
        assert_eq!(sender_key("ada@example.test"), "ada@example.test");
        assert_eq!(sender_key("Unknown Sender"), "");
    }

    #[test]
    fn evaluation_reports_both_rankings_and_missed_cases() {
        let fixture: EvaluationFixture =
            serde_json::from_str(include_str!("../tests/fixtures/priority-eval.json")).unwrap();
        let report = evaluate(&fixture).unwrap();
        assert_eq!(report.priority.recall_at_k, 1.0);
        assert_eq!(report.chronological.relevant_in_top_k, 1);
        assert_eq!(report.priority.missed_relevant_ids.len(), 0);
        assert_eq!(report.chronological.missed_relevant_ids.len(), 2);
    }
}
