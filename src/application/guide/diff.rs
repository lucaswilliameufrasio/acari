use std::collections::BTreeMap;

use super::{GuideReport, NextStep, category_slug, load_saved_report};

pub(super) fn compare_saved_report(report: &GuideReport, requested_steps: &mut Vec<NextStep>) {
    let previous = load_saved_report();
    match previous {
        Some(old)
            if old.scan_errors == 0
                && report.scan_errors == 0
                && old.min_bytes == report.min_bytes
                && old
                    .roots
                    .iter()
                    .map(|r| &r.path)
                    .eq(report.roots.iter().map(|r| &r.path)) =>
        {
            let mut changes = BTreeMap::new();
            for (snapshot, sign) in [(&old, -1i128), (report, 1)] {
                for f in &snapshot.findings {
                    *changes.entry(f.path.display().to_string()).or_insert(0) +=
                        i128::from(f.bytes) * sign;
                }
                for c in &snapshot.categories {
                    *changes
                        .entry(format!("category: {}", category_slug(c.category)))
                        .or_insert(0) += i128::from(c.bytes) * sign;
                }
            }
            let before = requested_steps.len();
            for (name, delta) in changes.into_iter().filter(|(_, d)| *d != 0) {
                requested_steps.push(NextStep {
                    title: format!("{name}: {delta:+} reported bytes"),
                    command: None,
                });
            }
            if requested_steps.len() == before {
                requested_steps.push(NextStep {
                    title: "No reported size changes.".into(),
                    command: None,
                });
            }
        }
        _ => requested_steps.push(NextStep {
            title: "No comparable complete baseline (check roots, minimum size and scan errors)."
                .into(),
            command: None,
        }),
    }
}
