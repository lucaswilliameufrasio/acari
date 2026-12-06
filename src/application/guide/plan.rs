use crate::domain::format_bytes;
use crate::domain::insights::{Category, Finding, Risk, non_overlapping_total};

use super::{GuideReport, NextStep};

pub(super) fn plan_recovery(report: &GuideReport, goal: u64, requested_steps: &mut Vec<NextStep>) {
    let mut chosen: Vec<&Finding> = Vec::new();
    for f in report
        .findings
        .iter()
        .filter(|f| f.risk == Risk::Safe && f.category != Category::Recurring)
    {
        if non_overlapping_total(chosen.iter().copied()) >= goal {
            break;
        }
        if chosen
            .iter()
            .any(|other| f.path.starts_with(&other.path) || other.path.starts_with(&f.path))
        {
            continue;
        }
        chosen.push(f);
        requested_steps.push(NextStep {
            title: format!("{}: {}", f.path.display(), format_bytes(f.bytes)),
            command: None,
        });
    }
    requested_steps.insert(
        0,
        NextStep {
            title: format!(
                "Recovery goal: {}; estimated: {}.",
                format_bytes(goal),
                format_bytes(non_overlapping_total(chosen))
            ),
            command: None,
        },
    );
}
