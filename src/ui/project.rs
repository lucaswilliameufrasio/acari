use std::io::{self, Stdout};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};

use crate::application::commands::merge_excludes;
use crate::config::target_config::{self, TargetConfig};
use crate::domain::project_scan::{self, builtin_patterns};
use crate::i18n::{Language, msg};
use crate::ui::app::run_tui;
use crate::ui::resolve_scroll;

#[derive(Clone, Copy, PartialEq)]
enum InputMode {
    Idle,
    AddPattern,
    AddRoot,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Patterns,
    Roots,
}

pub struct ProjectTui {
    config_file: std::path::PathBuf,
    cfg: TargetConfig,
    builtins: Vec<&'static str>,
    selected_pattern: usize,
    selected_root: usize,
    focus: Focus,
    input_mode: InputMode,
    input_buf: String,
    status: String,
    pending_removal: Option<usize>,
    pattern_scroll: usize,
    root_scroll: usize,
    lang: Language,
}

impl ProjectTui {
    fn new(cfg: TargetConfig, lang: Language, config_file: std::path::PathBuf) -> Self {
        let builtins = builtin_patterns();
        let focus = if cfg.project_scan.roots.is_empty() {
            Focus::Roots
        } else {
            Focus::Patterns
        };
        let status = if cfg.project_scan.roots.is_empty() {
            format!(
                "{} — {}.",
                msg::no_roots_configured(lang),
                msg::project_hint_add_root(lang)
            )
        } else if cfg.project_scan.patterns.is_empty() {
            msg::project_hint_add_pattern(lang).to_string()
        } else {
            String::new()
        };
        Self {
            config_file,
            cfg,
            builtins,
            selected_pattern: 0,
            selected_root: 0,
            focus,
            input_mode: InputMode::Idle,
            input_buf: String::new(),
            status,
            pending_removal: None,
            pattern_scroll: 0,
            root_scroll: 0,
            lang,
        }
    }

    fn run(&mut self, terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> UiAction {
        loop {
            let _ = terminal.draw(|frame| self.draw(frame.area(), frame));

            if event::poll(std::time::Duration::from_millis(50)).unwrap_or(false)
                && let Event::Key(key) = event::read().unwrap_or(Event::Key(KeyCode::Esc.into()))
                && key.kind == KeyEventKind::Press
            {
                match self.input_mode {
                    InputMode::AddPattern | InputMode::AddRoot => {
                        self.handle_input(key.code);
                    }
                    InputMode::Idle => {
                        let action = self.handle_key(key.code);
                        if !matches!(action, UiAction::None) {
                            return action;
                        }
                    }
                }
            }
        }
    }

    fn handle_input(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char(c) if c != '\n' && c != '\r' => {
                self.input_buf.push(c);
            }
            KeyCode::Backspace => {
                self.input_buf.pop();
            }
            KeyCode::Esc => {
                self.input_mode = InputMode::Idle;
                self.input_buf.clear();
                self.status = String::new();
            }
            KeyCode::Enter => {
                self.confirm_input();
            }
            _ => {}
        }
    }

    fn confirm_input(&mut self) {
        let val = self.input_buf.trim().to_string();
        match self.input_mode {
            InputMode::AddPattern => {
                if val.is_empty() {
                    self.status = msg::project_empty_pattern(self.lang).to_string();
                } else if self.builtins.iter().any(|p| p == &val) {
                    self.status = msg::pattern_is_builtin(self.lang).replace("{pattern}", &val);
                } else {
                    match self.cfg.add_pattern(&val) {
                        Ok(true) => {
                            let _ = target_config::save_config_at(&self.cfg, &self.config_file);
                            self.status = msg::pattern_added(self.lang).replace("{pattern}", &val);
                        }
                        Ok(false) => {
                            self.status = msg::pattern_exists(self.lang).replace("{pattern}", &val);
                        }
                        Err(_) => {
                            self.status = msg::pattern_invalid_name(self.lang).to_string();
                        }
                    }
                }
            }
            InputMode::AddRoot => {
                let mut updated = self.cfg.clone();
                match updated.add_project_root(&val) {
                    Ok(true) => match target_config::save_config_at(&updated, &self.config_file) {
                        Ok(()) => {
                            self.cfg = updated;
                            self.status = msg::root_added(self.lang).replace("{path}", &val);
                        }
                        Err(error) => self.status = error.to_string(),
                    },
                    Ok(false) => {
                        self.status = msg::root_already_exists(self.lang).replace("{path}", &val)
                    }
                    Err(error) => self.status = error.to_string(),
                }
            }
            InputMode::Idle => {}
        }
        self.input_mode = InputMode::Idle;
        self.input_buf.clear();
    }

    fn handle_key(&mut self, key: KeyCode) -> UiAction {
        if let Some(idx) = self.pending_removal.take() {
            match key {
                KeyCode::Char('y') | KeyCode::Enter => {
                    self.cfg.project_scan.patterns.remove(idx);
                    let _ = target_config::save_config_at(&self.cfg, &self.config_file);
                    let label = format!("#{}", idx + 1);
                    self.status = msg::pattern_removed(self.lang).replace("{pattern}", &label);
                    let custom_start = self.builtins.len();
                    if self.selected_pattern >= custom_start + self.cfg.project_scan.patterns.len()
                    {
                        self.selected_pattern = self.selected_pattern.saturating_sub(1);
                    }
                }
                _ => {
                    self.status = String::new();
                }
            }
            return UiAction::None;
        }

        match key {
            KeyCode::Char('q') => return UiAction::Quit,
            KeyCode::Esc => return UiAction::Quit,
            KeyCode::Char('a') => {
                self.input_mode = InputMode::AddPattern;
                self.input_buf.clear();
                self.status = msg::project_prompt_pattern(self.lang).to_string();
            }
            KeyCode::Char('r') => match self.focus {
                Focus::Patterns => {
                    let idx = self.selected_pattern;
                    let custom_start = self.builtins.len();
                    if idx < custom_start {
                        let name = self.builtins.get(idx).unwrap_or(&"");
                        self.status = msg::pattern_is_builtin(self.lang).replace("{pattern}", name);
                    } else {
                        let custom_idx = idx - custom_start;
                        if custom_idx < self.cfg.project_scan.patterns.len() {
                            let label = format!("#{}", custom_idx + 1);
                            self.status =
                                msg::confirm_remove_pattern(self.lang).replace("{pattern}", &label);
                            self.pending_removal = Some(custom_idx);
                        }
                    }
                }
                Focus::Roots => {
                    let idx = self.selected_root;
                    if idx < self.cfg.project_scan.roots.len() {
                        let mut updated = self.cfg.clone();
                        let removed = updated.project_scan.roots.remove(idx);
                        match target_config::save_config_at(&updated, &self.config_file) {
                            Ok(()) => {
                                self.cfg = updated;
                                self.status =
                                    msg::root_removed(self.lang).replace("{path}", &removed);
                            }
                            Err(error) => self.status = error.to_string(),
                        }
                    }
                    if self.selected_root >= self.cfg.project_scan.roots.len() {
                        self.selected_root = self.selected_root.saturating_sub(1);
                    }
                }
            },
            KeyCode::Char('p') => {
                self.input_mode = InputMode::AddRoot;
                self.input_buf = dirs::home_dir()
                    .and_then(|home| {
                        target_config::suggested_project_roots(&home)
                            .into_iter()
                            .find(|path| {
                                !self
                                    .cfg
                                    .project_scan
                                    .roots
                                    .contains(&path.display().to_string())
                            })
                    })
                    .map(|path| path.display().to_string())
                    .unwrap_or_default();
                self.status = msg::project_prompt_root(self.lang).to_string();
            }
            KeyCode::Char('s') => {
                if self.cfg.project_scan.roots.is_empty() {
                    self.status = msg::no_roots_configured(self.lang).to_string();
                } else {
                    self.status = msg::starting_scan(self.lang).to_string();
                    let _ = target_config::save_config_at(&self.cfg, &self.config_file);
                    let _ = terminal_cleanup();
                    return UiAction::RunScan;
                }
            }
            KeyCode::Char('d') => {
                if self.cfg.project_scan.roots.is_empty() {
                    self.status = msg::no_roots_configured(self.lang).to_string();
                } else {
                    self.status = msg::starting_dry_run(self.lang).to_string();
                    let _ = target_config::save_config_at(&self.cfg, &self.config_file);
                    let _ = terminal_cleanup();
                    return UiAction::RunDryRun;
                }
            }
            KeyCode::Tab => {
                self.focus = match self.focus {
                    Focus::Patterns => Focus::Roots,
                    Focus::Roots => Focus::Patterns,
                };
            }
            KeyCode::Up => match self.focus {
                Focus::Patterns => {
                    self.selected_pattern = self.selected_pattern.saturating_sub(1);
                }
                Focus::Roots => {
                    self.selected_root = self.selected_root.saturating_sub(1);
                }
            },
            KeyCode::Down => match self.focus {
                Focus::Patterns => {
                    let max = self.builtins.len() + self.cfg.project_scan.patterns.len();
                    if self.selected_pattern + 1 < max {
                        self.selected_pattern += 1;
                    }
                }
                Focus::Roots => {
                    if self.selected_root + 1 < self.cfg.project_scan.roots.len() {
                        self.selected_root += 1;
                    }
                }
            },
            _ => {}
        }
        UiAction::None
    }

    fn draw(&mut self, area: Rect, frame: &mut ratatui::Frame) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(5),
                Constraint::Length(8),
                Constraint::Length(1),
            ])
            .split(area);

        let title = Paragraph::new(msg::project_tui_title(self.lang))
            .style(
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            )
            .block(Block::default().borders(Borders::ALL));
        frame.render_widget(title, chunks[0]);

        self.draw_patterns_roots(chunks[1], frame);
        self.draw_actions(chunks[2], frame);
        self.draw_footer(chunks[3], frame);
    }

    fn draw_patterns_roots(&mut self, area: Rect, frame: &mut ratatui::Frame) {
        let sections = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(area);

        self.draw_patterns_list(sections[0], frame);
        self.draw_roots_list(sections[1], frame);
    }

    fn draw_patterns_list(&mut self, area: Rect, frame: &mut ratatui::Frame) {
        let visible = (area.height.saturating_sub(2)).max(1) as usize;
        self.pattern_scroll = resolve_scroll(self.selected_pattern, self.pattern_scroll, visible);
        let total = self.builtins.len() + self.cfg.project_scan.patterns.len();
        let mut all_items: Vec<ListItem> = Vec::new();

        for (i, p) in self.builtins.iter().enumerate() {
            let prefix = if self.focus == Focus::Patterns && i == self.selected_pattern {
                ">"
            } else {
                " "
            };
            let display = if p.len() > 30 {
                format!("{}...", &p[..27])
            } else {
                p.to_string()
            };
            all_items.push(
                ListItem::new(format!(
                    "{} {:<24}  [{}]",
                    prefix,
                    display,
                    msg::pattern_layout_label(self.lang)
                ))
                .style(Style::default().fg(Color::DarkGray)),
            );
        }

        if !self.cfg.project_scan.patterns.is_empty() {
            for (i, p) in self.cfg.project_scan.patterns.iter().enumerate() {
                let idx = self.builtins.len() + i;
                let prefix = if self.focus == Focus::Patterns && idx == self.selected_pattern {
                    ">"
                } else {
                    " "
                };
                let display = if p.len() > 30 {
                    format!("{}...", &p[..27])
                } else {
                    p.clone()
                };
                all_items.push(ListItem::new(format!(
                    "{} {:<24}  [{}]",
                    prefix,
                    display,
                    msg::custom_layout_label(self.lang)
                )));
            }
        }

        let start = self.pattern_scroll.min(all_items.len());
        let end = (start + visible).min(all_items.len());
        let visible_items: Vec<ListItem> = all_items[start..end].to_vec();

        let list = List::new(visible_items).block(Block::default().borders(Borders::ALL).title(
            format!("{} ({})", msg::project_patterns_title(self.lang), total),
        ));
        frame.render_widget(list, area);
    }

    fn draw_roots_list(&mut self, area: Rect, frame: &mut ratatui::Frame) {
        let visible = (area.height.saturating_sub(2)).max(1) as usize;
        self.root_scroll = resolve_scroll(self.selected_root, self.root_scroll, visible);
        let mut all_items: Vec<ListItem> = Vec::new();

        if self.cfg.project_scan.roots.is_empty() {
            all_items.push(
                ListItem::new(format!("  {}", msg::no_roots_configured(self.lang)))
                    .style(Style::default().fg(Color::DarkGray)),
            );
        }

        for (i, root) in self.cfg.project_scan.roots.iter().enumerate() {
            let prefix = if self.focus == Focus::Roots && i == self.selected_root {
                ">"
            } else {
                " "
            };
            all_items.push(ListItem::new(format!("{} {}", prefix, root)));
        }

        let start = self.root_scroll.min(all_items.len());
        let end = (start + visible).min(all_items.len());
        let visible_items: Vec<ListItem> = all_items[start..end].to_vec();

        let list = List::new(visible_items).block(
            Block::default()
                .borders(Borders::ALL)
                .title(msg::project_roots_title(self.lang)),
        );
        frame.render_widget(list, area);
    }

    fn draw_actions(&self, area: Rect, frame: &mut ratatui::Frame) {
        let lines = [
            format!(
                "[s] {}    [d] {}",
                msg::project_action_scan(self.lang),
                msg::project_action_dry_run(self.lang)
            ),
            format!(
                "[a] {}    [p] {}",
                msg::project_action_add_pattern(self.lang),
                msg::project_action_add_root(self.lang)
            ),
            format!(
                "[r] {}    [Tab] {}",
                msg::project_action_remove(self.lang),
                msg::project_action_switch(self.lang)
            ),
            format!("[q] {}", msg::project_action_quit(self.lang)),
        ];

        let text = lines.join("\n");
        let paragraph = Paragraph::new(text)
            .style(Style::default().fg(Color::Cyan))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(msg::project_actions_title(self.lang)),
            );
        frame.render_widget(paragraph, area);
    }

    fn draw_footer(&self, area: Rect, frame: &mut ratatui::Frame) {
        let text = match self.input_mode {
            InputMode::AddPattern | InputMode::AddRoot => {
                let prompt = if self.input_mode == InputMode::AddPattern {
                    msg::project_prompt_pattern(self.lang)
                } else {
                    msg::project_prompt_root(self.lang)
                };
                format!("{} {}", prompt, self.input_buf)
            }
            InputMode::Idle => {
                if self.status.is_empty() {
                    String::new()
                } else {
                    self.status.clone()
                }
            }
        };
        let paragraph = Paragraph::new(text).style(Style::default().fg(Color::Yellow));
        frame.render_widget(paragraph, area);
    }
}

enum UiAction {
    None,
    Quit,
    RunScan,
    RunDryRun,
}

fn terminal_cleanup() -> Result<()> {
    disable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, LeaveAlternateScreen)?;
    Ok(())
}

fn terminal_setup() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(terminal)
}

pub fn run_project_tui(cfg: &TargetConfig, lang: Language) -> Result<()> {
    let mut current_cfg = cfg.clone();

    loop {
        let mut terminal = terminal_setup()?;
        let mut tui = ProjectTui::new(current_cfg.clone(), lang, target_config::config_path());
        let action = tui.run(&mut terminal);
        if matches!(action, UiAction::Quit) {
            terminal_cleanup()?;
            return Ok(());
        }

        let io_priority = tui.cfg.scan.io_priority;
        let roots = tui.cfg.project_scan.roots.clone();
        let patterns = tui.cfg.project_scan.patterns.clone();
        let excludes = merge_excludes(&[], &tui.cfg.scan.exclude_patterns);

        let discovery =
            project_scan::discover_junk_dirs_report(&roots, &patterns, false, &excludes);
        let discovered = discovery.targets;

        if discovered.is_empty() {
            if discovery.errors == 0 {
                println!("{}", msg::no_junk_found(lang));
            } else {
                println!(
                    "{}",
                    msg::incomplete_scan(lang).replace("{errors}", &discovery.errors.to_string())
                );
            }
            println!("Press Enter to continue...");
            current_cfg = tui.cfg;
            wait_for_key();
            continue;
        }

        run_tui(
            &discovered,
            excludes,
            lang,
            io_priority,
            false,
            true,
            discovery.errors,
        )?;

        current_cfg = target_config::load_config();
    }
}

fn wait_for_key() {
    let mut buf = String::new();
    let _ = io::stdin().read_line(&mut buf);
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;

    use crate::config::target_config::TargetConfig;
    use crate::i18n::Language;
    use crate::ui::resolve_scroll;

    use super::ProjectTui;

    fn make_tui() -> (ProjectTui, tempfile::TempDir) {
        let mut cfg = TargetConfig::default();
        cfg.project_scan.patterns.push(".foo".into());
        cfg.project_scan.patterns.push(".bar".into());
        cfg.project_scan.patterns.push(".baz".into());
        let dir = tempfile::tempdir().unwrap();
        let mut tui = ProjectTui::new(cfg, Language::English, dir.path().join("config.toml"));
        tui.focus = super::Focus::Patterns;
        (tui, dir)
    }

    #[test]
    fn empty_roots_focus_setup_and_p_opens_editable_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut tui = ProjectTui::new(
            TargetConfig::default(),
            Language::English,
            dir.path().join("config.toml"),
        );
        assert!(tui.focus == super::Focus::Roots);
        assert!(tui.status.contains("root"));
        tui.handle_key(KeyCode::Char('p'));
        assert!(tui.input_mode == super::InputMode::AddRoot);
        assert!(tui.cfg.project_scan.roots.is_empty());
        tui.handle_input(KeyCode::Esc);
        assert!(tui.cfg.project_scan.roots.is_empty());
    }

    #[test]
    fn invalid_root_keeps_configuration_and_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut tui = ProjectTui::new(
            TargetConfig::default(),
            Language::English,
            dir.path().join("config.toml"),
        );
        tui.input_mode = super::InputMode::AddRoot;
        tui.input_buf = "/".into();
        tui.confirm_input();
        assert!(tui.cfg.project_scan.roots.is_empty());
        assert!(tui.status.contains("system"));
    }

    // --- resolve_scroll ---

    #[test]
    fn resolve_scroll_above() {
        assert_eq!(resolve_scroll(0, 5, 3), 0);
    }

    #[test]
    fn resolve_scroll_below() {
        assert_eq!(resolve_scroll(9, 5, 3), 7);
    }

    #[test]
    fn resolve_scroll_stays_visible() {
        assert_eq!(resolve_scroll(6, 5, 3), 5);
    }

    #[test]
    fn resolve_scroll_visible_start() {
        assert_eq!(resolve_scroll(5, 5, 3), 5);
    }

    #[test]
    fn resolve_scroll_zero_visible() {
        assert_eq!(resolve_scroll(3, 5, 0), 0);
    }

    // --- pending_removal ---

    #[test]
    fn r_on_custom_pattern_sets_pending_removal() {
        let (mut tui, _dir) = make_tui();
        tui.selected_pattern = tui.builtins.len(); // first custom pattern
        let _action = tui.handle_key(KeyCode::Char('r'));
        assert!(tui.pending_removal.is_some(), "should set pending_removal");
        assert!(tui.status.contains("#1"), "status should show index #1");
    }

    #[test]
    fn y_confirms_and_removes_pattern() {
        let (mut tui, _dir) = make_tui();
        tui.selected_pattern = tui.builtins.len(); // first custom pattern
        tui.handle_key(KeyCode::Char('r'));
        assert_eq!(tui.cfg.project_scan.patterns.len(), 3, "before confirm");
        tui.handle_key(KeyCode::Char('y'));
        assert_eq!(tui.cfg.project_scan.patterns.len(), 2, "one removed");
        assert!(tui.config_file.is_file());
        assert!(tui.pending_removal.is_none(), "no longer pending");
    }

    #[test]
    fn n_cancels_pending_removal() {
        let (mut tui, _dir) = make_tui();
        tui.selected_pattern = tui.builtins.len(); // first custom pattern
        tui.handle_key(KeyCode::Char('r'));
        assert!(tui.pending_removal.is_some());
        tui.handle_key(KeyCode::Char('n'));
        assert!(tui.pending_removal.is_none(), "cancelled");
        assert_eq!(tui.cfg.project_scan.patterns.len(), 3, "pattern kept");
    }

    #[test]
    fn r_on_builtin_shows_error() {
        let (mut tui, _dir) = make_tui();
        tui.selected_pattern = 0; // first built-in
        let _action = tui.handle_key(KeyCode::Char('r'));
        assert!(
            tui.pending_removal.is_none(),
            "should NOT set pending for built-in"
        );
        assert!(
            tui.status.contains("built") || tui.status.contains("embutido"),
            "status should mention built-in"
        );
    }

    #[test]
    fn enter_confirms_pending_removal() {
        let (mut tui, _dir) = make_tui();
        tui.selected_pattern = tui.builtins.len();
        tui.handle_key(KeyCode::Char('r'));
        assert!(tui.pending_removal.is_some());
        tui.handle_key(KeyCode::Enter);
        assert_eq!(tui.cfg.project_scan.patterns.len(), 2);
    }

    #[test]
    fn other_key_cancels_pending_removal() {
        let (mut tui, _dir) = make_tui();
        tui.selected_pattern = tui.builtins.len();
        tui.handle_key(KeyCode::Char('r'));
        tui.handle_key(KeyCode::Char('x'));
        assert!(tui.pending_removal.is_none(), "cancelled");
        assert_eq!(tui.cfg.project_scan.patterns.len(), 3);
    }
}
