use std::path::Path;

use crate::domain::format_bytes;
use crate::domain::insights::{Category, Finding, display_path, non_overlapping_total};
use crate::i18n::Language;
use crate::infrastructure::explore;

use super::{GuideOptions, GuideReport, category_slug, tr};

/// Render the report as human text.
pub fn render_text(report: &GuideReport, opts: &GuideOptions, lang: Language) -> String {
    use std::fmt::Write as _;

    let home = dirs::home_dir()
        .and_then(|h| h.canonicalize().ok())
        .unwrap_or_default();
    let mut out = String::new();

    if let Some(v) = &report.volume {
        let pct = if v.total > 0 {
            v.used as f64 * 100.0 / v.total as f64
        } else {
            0.0
        };
        let _ = writeln!(
            out,
            "{} {}: {} {}, {} {} ({pct:.0}%), {} {}",
            tr(lang, "Disco", "Disk"),
            v.path.display(),
            format_bytes(v.total),
            tr(lang, "no total", "total"),
            format_bytes(v.used),
            tr(lang, "usados", "used"),
            format_bytes(v.free),
            tr(lang, "livres", "free"),
        );
    }
    let roots: Vec<String> = report
        .roots
        .iter()
        .map(|r| {
            format!(
                "{} ({})",
                display_path(&r.path, &home),
                format_bytes(r.bytes)
            )
        })
        .collect();
    let _ = writeln!(
        out,
        "{} {} {} {:.0}s.",
        tr(lang, "Varri", "Scanned"),
        roots.join(", "),
        tr(lang, "em", "in"),
        report.elapsed_secs
    );
    let scanned: u64 = report
        .roots
        .iter()
        .filter(|r| {
            report
                .volume
                .as_ref()
                .is_none_or(|v| explore::device_of(&r.path) == explore::device_of(&v.path))
        })
        .map(|r| r.bytes)
        .sum();
    let compressed = report.volume.as_ref().is_some_and(|v| scanned > v.used);
    if compressed {
        let _ = writeln!(
            out,
            "{}",
            tr(
                lang,
                "As raízes neste volume somam mais que o uso do volume. Verifique blocos compartilhados e compressão.",
                "Root totals on this volume exceed the reported volume usage. Check shared blocks and compression."
            ),
        );
    } else if let Some(outside) = report.outside_roots {
        let _ = writeln!(
            out,
            "{} {}",
            format_bytes(outside),
            tr(
                lang,
                "de diferença entre o uso do volume e os bytes medidos nestas raízes.",
                "gap between volume usage and bytes measured under the scan roots."
            ),
        );
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "{}",
        tr(lang, "Para onde foi o espaço:", "Where the space went:")
    );

    for cat in &report.categories {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "{:>11}  {}",
            format_bytes(cat.bytes),
            cat.label.to_uppercase()
        );
        let items: Vec<&Finding> = report
            .findings
            .iter()
            .filter(|f| f.category == cat.category)
            .collect();
        let limit = if opts.per_category == 0 || opts.category.is_some() {
            items.len()
        } else {
            opts.per_category
        };
        for f in items.iter().take(limit) {
            render_finding(&mut out, f, &home, lang);
        }
        if items.len() > limit {
            let rest = &items[limit..];
            let _ = writeln!(
                out,
                "             … {} {} ({}) → acari guide --category {}",
                tr(lang, "e mais", "and"),
                rest.len(),
                format_bytes(non_overlapping_total(rest.iter().copied())),
                category_slug(cat.category),
            );
        }
    }

    let t = &report.totals;
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", tr(lang, "Resumo:", "Summary:"));
    let _ = writeln!(
        out,
        "  {:>11}  {}",
        format_bytes(t.safe),
        tr(
            lang,
            "regenera sozinho (caches e builds)",
            "regenerates on its own (caches and builds)"
        )
    );
    let _ = writeln!(
        out,
        "  {:>11}  {}",
        format_bytes(t.app),
        tr(
            lang,
            "gerenciado por apps (jogos, VMs...)",
            "managed by apps (games, VMs...)"
        )
    );
    let _ = writeln!(
        out,
        "  {:>11}  {}",
        format_bytes(t.review),
        tr(
            lang,
            "seus dados ou desconhecido: revise",
            "your data or unknown: review"
        )
    );

    for admin in &report.requires_admin {
        let _ = writeln!(out, "requires_admin: {} — {}", admin.target, admin.command);
    }
    if !report.next_steps.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "{}", tr(lang, "Próximos passos:", "Next steps:"));
        for (i, step) in report.next_steps.iter().enumerate() {
            let _ = writeln!(out, "  {}. {}", i + 1, step.title);
            if let Some(cmd) = &step.command {
                let _ = writeln!(out, "     $ {cmd}");
            }
        }
    }
    if report.scan_errors > 0 {
        for path in &report.unmeasured_paths {
            let _ = writeln!(
                out,
                "  {}: {}",
                tr(lang, "Não medido", "Not measured"),
                path.display()
            );
        }
        for path in &report.denied_paths {
            let _ = writeln!(
                out,
                "  {}: {}",
                tr(lang, "Acesso negado", "Access denied"),
                path.display()
            );
        }
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "{}",
            match lang {
                Language::Portuguese => format!(
                    "{} itens não puderam ser lidos (sem permissão?); os números podem estar um pouco abaixo.",
                    report.scan_errors
                ),
                Language::English => format!(
                    "{} entries could not be read (permissions?); numbers may be slightly low.",
                    report.scan_errors
                ),
            }
        );
    }
    out
}

fn render_finding(out: &mut String, f: &Finding, home: &Path, lang: Language) {
    use std::fmt::Write as _;

    let shown = display_path(&f.path, home);
    let mut head = if f.label == shown || f.label.starts_with(&shown) {
        f.label.clone()
    } else if shown.starts_with(&f.label) {
        shown.clone()
    } else {
        format!("{}  {}", f.label, shown)
    };
    if let Some(days) = f.idle_days
        && matches!(f.category, Category::ProjectBuilds | Category::Worktrees)
    {
        let _ = write!(
            head,
            "  ({} {days} {})",
            tr(lang, "parado há", "idle"),
            match (days == 1, lang) {
                (true, Language::Portuguese) => "dia",
                (true, Language::English) => "day",
                (false, Language::Portuguese) => "dias",
                (false, Language::English) => "days",
            }
        );
    }
    let _ = writeln!(
        out,
        "  {:>11}  {head}  [{}]",
        format_bytes(f.bytes),
        f.risk.label(lang)
    );
    if !f.details.is_empty() {
        let parts: Vec<String> = f
            .details
            .iter()
            .map(|d| format!("{} {}", d.name, format_bytes(d.bytes)))
            .collect();
        let _ = writeln!(out, "               {}", parts.join(" · "));
    }
    if !matches!(f.category, Category::ProjectBuilds) && !f.hint.is_empty() {
        let _ = writeln!(out, "               → {}", f.hint);
    }
    if let Some(cmd) = f.action.command_line() {
        let _ = writeln!(out, "               $ {cmd}");
    }
}
