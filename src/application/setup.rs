//! `acari setup`: an interactive, re-runnable wizard. Each step explains what
//! it configures, shows the current state and proposes sensible defaults, so
//! nobody has to learn the individual `acari project ...` subcommands.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::target_config::{self, TargetConfig};
use crate::domain::insights::display_path;
use crate::i18n::Language;
use crate::infrastructure::agents;

/// Steps the wizard knows. Running `acari setup <step>` runs only that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SetupStep {
    /// Folders where your code lives (enables `acari project`)
    Projects,
    /// MCP server and low-disk hook for AI agents (Claude Code, Codex, opencode)
    Agents,
    /// Desktop notification when the disk is low and a weekly report refresh
    Reminders,
    /// When the disk counts as "low" (free space thresholds)
    Alerts,
}

impl SetupStep {
    pub const ALL: &'static [SetupStep] = &[
        SetupStep::Projects,
        SetupStep::Agents,
        SetupStep::Reminders,
        SetupStep::Alerts,
    ];

    fn title(self, lang: Language) -> &'static str {
        match self {
            SetupStep::Projects => tr(lang, "Pastas de projetos", "Project folders"),
            SetupStep::Agents => tr(lang, "Agentes de IA", "AI agents"),
            SetupStep::Reminders => tr(lang, "Lembretes do sistema", "System reminders"),
            SetupStep::Alerts => tr(lang, "Limites", "Thresholds"),
        }
    }
}

/// Input/output used by the wizard, swappable in tests.
pub trait Prompter {
    /// Ask a question; `None` means "no interactive answer available".
    fn ask(&mut self, question: &str) -> Option<String>;
    fn say(&mut self, line: &str);
    /// `--yes`: accept defaults even for changes outside acari's own config.
    fn assume_yes(&self) -> bool {
        false
    }
}

/// Terminal prompter. Without a TTY on stdin every question takes its
/// default, so `acari setup` stays scriptable.
pub struct TerminalPrompter {
    interactive: bool,
    assume_yes: bool,
}

impl TerminalPrompter {
    pub fn new(assume_yes: bool) -> Self {
        Self {
            interactive: !assume_yes && std::io::stdin().is_terminal(),
            assume_yes,
        }
    }
}

impl Prompter for TerminalPrompter {
    fn assume_yes(&self) -> bool {
        self.assume_yes
    }

    fn ask(&mut self, question: &str) -> Option<String> {
        if !self.interactive {
            return None;
        }
        print!("{question} ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim().to_string()),
        }
    }

    fn say(&mut self, line: &str) {
        println!("{line}");
    }
}

fn tr(lang: Language, pt: &'static str, en: &'static str) -> &'static str {
    match lang {
        Language::Portuguese => pt,
        Language::English => en,
    }
}

/// Parse a yes/no answer; empty or unrecognised input yields `default`.
pub fn parse_yes_no(answer: Option<&str>, default: bool) -> bool {
    match answer.map(|a| a.trim().to_lowercase()).as_deref() {
        Some("s" | "sim" | "y" | "yes") => true,
        Some("n" | "nao" | "não" | "no") => false,
        _ => default,
    }
}

fn confirm(p: &mut dyn Prompter, question: &str, default: bool, lang: Language) -> bool {
    let suffix = match (default, lang) {
        (true, Language::Portuguese) => "[S/n]",
        (false, Language::Portuguese) => "[s/N]",
        (true, Language::English) => "[Y/n]",
        (false, Language::English) => "[y/N]",
    };
    let answer = p.ask(&format!("{question} {suffix}"));
    parse_yes_no(answer.as_deref(), default)
}

pub struct SetupContext<'a> {
    pub cfg: TargetConfig,
    pub home: PathBuf,
    pub lang: Language,
    pub prompter: &'a mut dyn Prompter,
    /// acari's own config changed and must be saved.
    pub changed: bool,
    /// Other programs' files were changed (agents, timers).
    pub external_changed: bool,
}

/// Load the config for a command that writes it. Unlike the read-only
/// loader, an existing file that cannot be read or parsed is an error: setup
/// must never replace it with defaults and lose the user's settings.
fn load_config_for_setup(path: &Path) -> Result<TargetConfig> {
    if !path.exists() {
        return Ok(TargetConfig::default());
    }
    let content = std::fs::read_to_string(path).with_context(|| {
        format!(
            "could not read config at {}; fix or remove it before running setup",
            path.display()
        )
    })?;
    toml::from_str(&content).with_context(|| {
        format!(
            "invalid TOML in {}; fix or remove it before running setup",
            path.display()
        )
    })
}

/// Run the given steps (all when empty) and save the config when it changed.
pub fn run_setup(
    steps: &[SetupStep],
    prompter: &mut dyn Prompter,
    lang: Language,
) -> Result<TargetConfig> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let mut ctx = SetupContext {
        cfg: load_config_for_setup(&target_config::config_path())?,
        home,
        lang,
        prompter,
        changed: false,
        external_changed: false,
    };
    run_steps(&mut ctx, steps)?;
    if ctx.changed {
        target_config::save_config(&ctx.cfg)?;
        let line = match lang {
            Language::Portuguese => format!(
                "Configuração salva em {}.",
                target_config::config_path().display()
            ),
            Language::English => format!(
                "Configuration saved to {}.",
                target_config::config_path().display()
            ),
        };
        ctx.prompter.say(&line);
    } else if !ctx.external_changed {
        ctx.prompter
            .say(tr(lang, "Nada mudou.", "Nothing changed."));
    }
    ctx.prompter.say(tr(
        lang,
        "Próximo passo: `acari guide` mostra o que está ocupando o disco. Rode `acari setup` de novo quando quiser ajustar.",
        "Next: `acari guide` shows what is filling your disk. Run `acari setup` again whenever you want to adjust.",
    ));
    Ok(ctx.cfg)
}

pub fn run_steps(ctx: &mut SetupContext<'_>, steps: &[SetupStep]) -> Result<()> {
    let steps = if steps.is_empty() {
        SetupStep::ALL
    } else {
        steps
    };
    let lang = ctx.lang;
    if steps.len() > 1 || steps == SetupStep::ALL {
        ctx.prompter.say(tr(
            lang,
            "Vamos configurar o acari. Enter aceita a opção em maiúscula.",
            "Let's set up acari. Press Enter to accept the capitalised option.",
        ));
    }
    for (i, step) in steps.iter().enumerate() {
        ctx.prompter.say("");
        ctx.prompter
            .say(&format!("[{}/{}] {}", i + 1, steps.len(), step.title(lang)));
        match step {
            SetupStep::Projects => step_projects(ctx)?,
            SetupStep::Agents => step_agents(ctx),
            SetupStep::Reminders => step_reminders(ctx),
            SetupStep::Alerts => step_alerts(ctx),
        }
    }
    ctx.prompter.say("");
    Ok(())
}

/// Like `confirm`, but for changes to other programs' files. `None` means
/// there was no interactive answer and `--yes` was not given: callers must
/// keep the current state instead of treating it as a negative answer.
fn confirm_external(p: &mut dyn Prompter, question: &str, lang: Language) -> Option<bool> {
    let suffix = tr(lang, "[S/n]", "[Y/n]");
    match p.ask(&format!("{question} {suffix}")) {
        Some(answer) => Some(parse_yes_no(Some(&answer), true)),
        None => p.assume_yes().then_some(true),
    }
}

/// The acari binary agents should launch: the one on PATH when present
/// (survives upgrades), otherwise the running executable.
pub fn acari_executable() -> PathBuf {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("acari");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .unwrap_or_else(|_| PathBuf::from("acari"))
}

fn apply_changes(ctx: &mut SetupContext<'_>, changes: &[agents::Change]) -> bool {
    if !changes.is_empty() {
        ctx.external_changed = true;
    }
    for change in changes {
        ctx.prompter
            .say(&format!("      {}", change.describe(&ctx.home)));
        if let Err(e) = change.apply() {
            ctx.prompter.say(&format!("      ! {e}"));
            // Later steps may depend on this one (a timer must not be enabled
            // after its unit failed to be written), so stop the plan here.
            return false;
        }
    }
    true
}

fn step_agents(ctx: &mut SetupContext<'_>) {
    let lang = ctx.lang;
    ctx.prompter.say(tr(
        lang,
        "  MCP: o agente consulta o disco e limpa com segurança (sempre simula antes).\n  Hook: no início de cada sessão o agente é avisado se o disco estiver apertado (silencioso quando está tudo bem).",
        "  MCP: the agent can inspect the disk and clean safely (always dry-runs first).\n  Hook: at the start of each session the agent is told when the disk is low (silent when all is fine).",
    ));
    let found = agents::detect(&ctx.home);
    if found.is_empty() {
        ctx.prompter.say(tr(
            lang,
            "  Nenhum agente encontrado (Claude Code, Codex, opencode). Rode `acari setup agents` depois de instalar um.",
            "  No agent found (Claude Code, Codex, opencode). Run `acari setup agents` after installing one.",
        ));
        return;
    }
    let names: Vec<&str> = found.iter().map(|a| a.name()).collect();
    ctx.prompter.say(&format!(
        "  {} {}",
        tr(lang, "Encontrei:", "Found:"),
        names.join(", ")
    ));
    let exe = acari_executable();
    if exe.components().any(|c| c.as_os_str() == "target") {
        ctx.prompter.say(tr(
            lang,
            "  Aviso: este é um build de desenvolvimento (target/); os agentes vão apontar para ele. Instale o acari e rode de novo para usar o binário instalado.",
            "  Warning: this is a development build (target/); agents will point to it. Install acari and re-run to use the installed binary.",
        ));
    }

    for agent in found {
        let home = ctx.home.clone();
        let current = agents::status(agent, &home);
        ctx.prompter.say(&format!("  {}", agent.name()));

        // MCP server.
        let question = match (current.mcp, lang) {
            (true, Language::Portuguese) => "    MCP instalado. Manter (e atualizar o caminho)?",
            (true, Language::English) => "    MCP installed. Keep (and refresh the path)?",
            (false, Language::Portuguese) => "    Instalar o MCP?",
            (false, Language::English) => "    Install the MCP server?",
        };
        let want = confirm_external(ctx.prompter, question, lang);
        let plan = match (want, current.mcp) {
            (Some(true), _) => agents::plan_mcp_install(agent, &home, &exe),
            (Some(false), true) => agents::plan_mcp_remove(agent, &home),
            _ => Ok(Vec::new()),
        };
        match plan {
            Ok(changes) => {
                apply_changes(ctx, &changes);
            }
            Err(e) => ctx.prompter.say(&format!("      ! {e}")),
        }

        // Session-start hook.
        if !agent.supports_hook() {
            ctx.prompter.say(tr(
                lang,
                "    Hook: não suportado por este agente (o MCP cobre).",
                "    Hook: not supported by this agent (the MCP server covers it).",
            ));
            continue;
        }
        let question = match (current.hook, lang) {
            (true, Language::Portuguese) => "    Hook de disco cheio instalado. Manter?",
            (true, Language::English) => "    Low-disk hook installed. Keep?",
            (false, Language::Portuguese) => "    Instalar o hook de disco cheio?",
            (false, Language::English) => "    Install the low-disk hook?",
        };
        let want = confirm_external(ctx.prompter, question, lang);
        let plan = match (want, current.hook) {
            (Some(true), _) => agents::plan_hook_install(agent, &home, &exe),
            (Some(false), true) => agents::plan_hook_remove(agent, &home),
            _ => Ok(Vec::new()),
        };
        match plan {
            Ok(changes) => {
                let applied = apply_changes(ctx, &changes);
                if applied && want == Some(true) && !current.hook && agent == agents::Agent::Codex {
                    ctx.prompter.say(tr(
                        lang,
                        "      O Codex vai pedir para confiar no hook na próxima sessão.",
                        "      Codex will ask you to trust the hook in its next session.",
                    ));
                }
            }
            Err(e) => ctx.prompter.say(&format!("      ! {e}")),
        }
    }
}

/// What to do with a reminder after the wizard's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReminderAction {
    Install,
    Remove,
    Keep,
}

/// A "no" to "installed but inactive: activate it?" means "leave it as it
/// is". Only an active schedule is removed on a negative answer, so a user
/// who declines reactivation keeps the files they configured.
fn reminder_action(want: Option<bool>, installed: bool, active: bool) -> ReminderAction {
    match want {
        Some(true) => ReminderAction::Install,
        Some(false) if installed && active => ReminderAction::Remove,
        _ => ReminderAction::Keep,
    }
}

fn step_reminders(ctx: &mut SetupContext<'_>) {
    use crate::infrastructure::schedule::{self, Job};

    let lang = ctx.lang;
    if !schedule::supported() {
        ctx.prompter.say(tr(
            lang,
            "  Este sistema não tem systemd (usuário) nem launchd; lembretes indisponíveis.",
            "  This system has neither systemd (user) nor launchd; reminders unavailable.",
        ));
        return;
    }
    if !schedule::notifier_available() {
        ctx.prompter.say(tr(
            lang,
            "  Aviso: `notify-send` não encontrado (pacote libnotify); a checagem roda, mas a notificação não aparece.",
            "  Warning: `notify-send` not found (libnotify package); checks run but no notification shows up.",
        ));
    }
    let exe = acari_executable();
    let home = ctx.home.clone();
    for job in [Job::Check, Job::Report] {
        let installed = schedule::is_installed(&home, job);
        // Files on disk do not prove the timer runs: ask the service manager.
        let active = schedule::is_active(job).unwrap_or(installed);
        let question = match (job, installed, active, lang) {
            (Job::Check, false, _, Language::Portuguese) => {
                "  Avisar com notificação quando o disco passar do limite (checa de hora em hora, sem varrer)?"
            }
            (Job::Check, false, _, Language::English) => {
                "  Notify me when the disk crosses the threshold (hourly check, no scan)?"
            }
            (Job::Check, true, true, Language::Portuguese) => {
                "  Notificação de disco cheio ativa. Manter?"
            }
            (Job::Check, true, true, Language::English) => "  Low-disk notification active. Keep?",
            (Job::Check, true, false, Language::Portuguese) => {
                "  Notificação de disco cheio instalada, mas inativa. Reativar?"
            }
            (Job::Check, true, false, Language::English) => {
                "  Low-disk notification is installed but inactive. Activate it?"
            }
            (Job::Report, false, _, Language::Portuguese) => {
                "  Atualizar o relatório toda semana em segundo plano (prioridade baixa)? Deixa `acari check`, hooks e MCP instantâneos."
            }
            (Job::Report, false, _, Language::English) => {
                "  Refresh the report weekly in the background (low priority)? Keeps `acari check`, hooks and MCP instant."
            }
            (Job::Report, true, true, Language::Portuguese) => "  Relatório semanal ativo. Manter?",
            (Job::Report, true, true, Language::English) => "  Weekly report active. Keep?",
            (Job::Report, true, false, Language::Portuguese) => {
                "  Relatório semanal instalado, mas inativo. Reativar?"
            }
            (Job::Report, true, false, Language::English) => {
                "  Weekly report is installed but inactive. Activate it?"
            }
        };
        let want = confirm_external(ctx.prompter, question, lang);
        let changes = match reminder_action(want, installed, active) {
            ReminderAction::Install => schedule::plan_install(&home, job, &exe),
            ReminderAction::Remove => schedule::plan_remove(&home, job),
            ReminderAction::Keep => Vec::new(),
        };
        apply_changes(ctx, &changes);
    }
}

fn ask_number(p: &mut dyn Prompter, question: &str, current: f64) -> Option<f64> {
    let answer = p.ask(&format!("{question} [{current}]"))?;
    let answer = answer.trim().trim_end_matches('%').replace(',', ".");
    if answer.is_empty() {
        return None;
    }
    answer.parse::<f64>().ok().filter(|v| *v >= 0.0)
}

fn step_alerts(ctx: &mut SetupContext<'_>) {
    let lang = ctx.lang;
    let t = ctx.cfg.alerts;
    ctx.prompter.say(&match lang {
        Language::Portuguese => format!(
            "  O disco conta como \"apertado\" abaixo de {}% livre ou {} GB livres, ou se perder {} GB em 24h. Usado por `acari check`, hooks e notificações.",
            t.min_free_percent, t.min_free_gb, t.fast_fill_gb
        ),
        Language::English => format!(
            "  The disk counts as \"low\" below {}% free or {} GB free, or when it loses {} GB in 24h. Used by `acari check`, hooks and notifications.",
            t.min_free_percent, t.min_free_gb, t.fast_fill_gb
        ),
    });
    if let Some(v) = ask_number(
        ctx.prompter,
        tr(
            lang,
            "  Avisar abaixo de quantos % livres?",
            "  Warn below how many % free?",
        ),
        t.min_free_percent,
    ) && v <= 100.0
        && (v - t.min_free_percent).abs() > f64::EPSILON
    {
        ctx.cfg.alerts.min_free_percent = v;
        ctx.changed = true;
    }
    if let Some(v) = ask_number(
        ctx.prompter,
        tr(
            lang,
            "  E abaixo de quantos GB livres?",
            "  And below how many GB free?",
        ),
        t.min_free_gb as f64,
    ) && v as u64 != t.min_free_gb
    {
        ctx.cfg.alerts.min_free_gb = v as u64;
        ctx.changed = true;
    }
    if let Some(v) = ask_number(
        ctx.prompter,
        tr(
            lang,
            "  Avisar se o disco perder quantos GB em 24h? (0 desliga)",
            "  Warn when the disk loses how many GB in 24h? (0 disables)",
        ),
        t.fast_fill_gb as f64,
    ) && v as u64 != t.fast_fill_gb
    {
        ctx.cfg.alerts.fast_fill_gb = v as u64;
        ctx.changed = true;
    }
}

fn step_projects(ctx: &mut SetupContext<'_>) -> Result<()> {
    let lang = ctx.lang;
    ctx.prompter.say(tr(
        lang,
        "  O acari procura builds (target/, node_modules/, .venv/...) dentro dessas pastas para `acari project`.",
        "  acari looks for builds (target/, node_modules/, .venv/...) inside these folders for `acari project`.",
    ));

    let current = ctx.cfg.project_scan.roots.clone();
    if current.is_empty() {
        ctx.prompter.say(tr(
            lang,
            "  Nenhuma configurada ainda.",
            "  None configured yet.",
        ));
    } else {
        ctx.prompter
            .say(tr(lang, "  Configuradas:", "  Configured:"));
        for root in &current {
            let shown = display_path(Path::new(root), &ctx.home);
            ctx.prompter.say(&format!("    {shown}"));
        }
        let mut keep = Vec::new();
        for root in &current {
            let shown = display_path(Path::new(root), &ctx.home);
            let question = match lang {
                Language::Portuguese => format!("  Manter {shown}?"),
                Language::English => format!("  Keep {shown}?"),
            };
            if confirm(ctx.prompter, &question, true, lang) {
                keep.push(root.clone());
            } else {
                ctx.changed = true;
            }
        }
        ctx.cfg.project_scan.roots = keep;
    }

    let suggestions: Vec<PathBuf> = target_config::suggested_project_roots(&ctx.home)
        .into_iter()
        .filter(|path| {
            // A root the user just removed must not come back as a suggestion.
            !current.iter().any(|r| Path::new(r) == path.as_path())
                && !ctx
                    .cfg
                    .project_scan
                    .roots
                    .iter()
                    .any(|r| Path::new(r) == path.as_path())
        })
        .collect();
    for path in suggestions {
        let shown = display_path(&path, &ctx.home);
        let question = match lang {
            Language::Portuguese => format!("  Adicionar {shown}?"),
            Language::English => format!("  Add {shown}?"),
        };
        if confirm(ctx.prompter, &question, true, lang)
            && ctx.cfg.add_project_root(&path.display().to_string())?
        {
            ctx.changed = true;
            ctx.prompter.say(&format!("    + {shown}"));
        }
    }

    while let Some(answer) = ctx.prompter.ask(tr(
        lang,
        "  Outra pasta (Enter para continuar):",
        "  Another folder (Enter to continue):",
    )) {
        if answer.is_empty() {
            break;
        }
        match ctx.cfg.add_project_root(&answer) {
            Ok(true) => {
                ctx.changed = true;
                ctx.prompter.say(&format!("    + {answer}"));
            }
            Ok(false) => {
                ctx.prompter
                    .say(tr(lang, "    Já estava na lista.", "    Already listed."))
            }
            Err(e) => ctx.prompter.say(&format!("    ! {e}")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;

    use super::*;

    struct Scripted {
        answers: VecDeque<Option<String>>,
        said: Vec<String>,
    }

    impl Scripted {
        fn new(answers: &[Option<&str>]) -> Self {
            Self {
                answers: answers.iter().map(|a| a.map(str::to_string)).collect(),
                said: Vec::new(),
            }
        }
    }

    impl Prompter for Scripted {
        fn ask(&mut self, question: &str) -> Option<String> {
            self.said.push(question.to_string());
            self.answers.pop_front().flatten()
        }
        fn say(&mut self, line: &str) {
            self.said.push(line.to_string());
        }
    }

    fn ctx<'a>(home: &Path, prompter: &'a mut dyn Prompter) -> SetupContext<'a> {
        SetupContext {
            cfg: TargetConfig::default(),
            home: home.to_path_buf(),
            lang: Language::English,
            prompter,
            changed: false,
            external_changed: false,
        }
    }

    fn fixture_home() -> tempfile::TempDir {
        #[cfg(target_os = "macos")]
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(target_os = "macos"))]
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("projects")).unwrap();
        fs::create_dir(temp.path().join("code")).unwrap();
        temp
    }

    #[test]
    fn parses_yes_no_in_both_languages() {
        assert!(parse_yes_no(Some("sim"), false));
        assert!(parse_yes_no(Some("Y"), false));
        assert!(!parse_yes_no(Some("não"), true));
        assert!(!parse_yes_no(Some("no"), true));
        assert!(parse_yes_no(Some(""), true));
        assert!(!parse_yes_no(None, false));
    }

    #[test]
    fn accepts_suggestions_by_default_when_not_interactive() {
        let home = fixture_home();
        let mut p = Scripted::new(&[]);
        let mut c = ctx(home.path(), &mut p);
        run_steps(&mut c, &[SetupStep::Projects]).unwrap();
        assert!(c.changed);
        assert_eq!(c.cfg.project_scan.roots.len(), 2);
    }

    #[test]
    fn honours_declined_suggestions_and_extra_folders() {
        let home = fixture_home();
        let extra = home.path().join("work");
        fs::create_dir(&extra).unwrap();
        // projects: no, code: yes, then one extra folder, then finish.
        let extra_str = extra.display().to_string();
        let mut p = Scripted::new(&[Some("n"), Some(""), Some(&extra_str), Some("")]);
        let mut c = ctx(home.path(), &mut p);
        run_steps(&mut c, &[SetupStep::Projects]).unwrap();
        let roots = &c.cfg.project_scan.roots;
        assert_eq!(roots.len(), 2, "{roots:?}");
        assert!(roots.iter().any(|r| r.ends_with("code")));
        assert!(roots.iter().any(|r| r.ends_with("work")));
        assert!(!roots.iter().any(|r| r.ends_with("projects")));
    }

    #[test]
    fn agents_step_changes_nothing_without_an_answer_or_yes() {
        let home = fixture_home();
        let mut p = Scripted::new(&[]);
        let mut c = ctx(home.path(), &mut p);
        run_steps(&mut c, &[SetupStep::Agents]).unwrap();
        assert!(!c.external_changed);
        assert!(!home.path().join(".claude/settings.json").exists());
    }

    #[test]
    fn agents_step_keeps_installed_integrations_without_an_answer() {
        let home = fixture_home();
        fs::create_dir(home.path().join(".claude")).unwrap();
        let settings = home.path().join(".claude/settings.json");
        fs::write(
            &settings,
            r#"{"hooks":{"SessionStart":[{"matcher":"","hooks":[{"type":"command","command":"/bin/acari check --hook"}]}]}}"#,
        )
        .unwrap();
        let mcp = home.path().join(".claude.json");
        fs::write(&mcp, r#"{"mcpServers":{"acari":{"command":"acari"}}}"#).unwrap();
        let before_settings = fs::read_to_string(&settings).unwrap();
        let before_mcp = fs::read_to_string(&mcp).unwrap();

        let mut p = Scripted::new(&[]);
        let mut c = ctx(home.path(), &mut p);
        run_steps(&mut c, &[SetupStep::Agents]).unwrap();

        assert!(!c.external_changed);
        assert_eq!(fs::read_to_string(&settings).unwrap(), before_settings);
        assert_eq!(fs::read_to_string(&mcp).unwrap(), before_mcp);
    }

    #[test]
    fn reminder_answers_distinguish_active_from_inactive_schedules() {
        assert_eq!(
            reminder_action(Some(false), true, false),
            ReminderAction::Keep,
            "declining reactivation must not delete an inactive schedule"
        );
        assert_eq!(
            reminder_action(Some(false), true, true),
            ReminderAction::Remove,
            "declining to keep an active schedule removes it"
        );
        assert_eq!(reminder_action(None, true, false), ReminderAction::Keep);
        assert_eq!(
            reminder_action(Some(true), false, false),
            ReminderAction::Install
        );
    }

    #[test]
    fn setup_refuses_to_replace_an_invalid_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "not = [valid toml").unwrap();
        assert!(load_config_for_setup(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "not = [valid toml");
    }

    #[test]
    fn alerts_step_updates_thresholds_and_keeps_defaults_on_enter() {
        let home = fixture_home();
        let mut p = Scripted::new(&[Some("10%"), Some(""), Some("0")]);
        let mut c = ctx(home.path(), &mut p);
        run_steps(&mut c, &[SetupStep::Alerts]).unwrap();
        assert!(c.changed);
        assert_eq!(c.cfg.alerts.min_free_percent, 10.0);
        assert_eq!(c.cfg.alerts.min_free_gb, 50);
        assert_eq!(c.cfg.alerts.fast_fill_gb, 0);
    }

    #[cfg(unix)]
    #[test]
    fn apply_changes_stops_after_a_failed_step() {
        let home = fixture_home();
        let mut p = Scripted::new(&[]);
        let mut c = ctx(home.path(), &mut p);
        let second = home.path().join("second.txt");
        let changes = vec![
            agents::Change::Run {
                program: "false".into(),
                args: Vec::new(),
                allow_failure: false,
            },
            agents::Change::WriteFile {
                path: second.clone(),
                content: "must not be written".into(),
                summary: "second step".into(),
            },
        ];
        assert!(!apply_changes(&mut c, &changes));
        assert!(!second.exists(), "a step after the failure must not run");
    }

    #[test]
    fn can_remove_existing_roots() {
        let home = fixture_home();
        let mut p = Scripted::new(&[Some("n"), Some("n"), Some("n"), Some("")]);
        let mut c = ctx(home.path(), &mut p);
        c.cfg
            .add_project_root(&home.path().join("projects").display().to_string())
            .unwrap();
        run_steps(&mut c, &[SetupStep::Projects]).unwrap();
        assert!(c.cfg.project_scan.roots.is_empty());
        assert!(c.changed);
    }

    #[test]
    fn a_removed_root_is_not_offered_again_as_a_suggestion() {
        let home = fixture_home();
        let mut p = Scripted::new(&[Some("n"), Some(""), Some("")]);
        let mut c = ctx(home.path(), &mut p);
        c.cfg
            .add_project_root(&home.path().join("projects").display().to_string())
            .unwrap();
        run_steps(&mut c, &[SetupStep::Projects]).unwrap();
        let roots = &c.cfg.project_scan.roots;
        assert!(
            !roots.iter().any(|r| r.ends_with("projects")),
            "the root the user removed came back: {roots:?}"
        );
        assert!(roots.iter().any(|r| r.ends_with("code")), "{roots:?}");
    }
}
