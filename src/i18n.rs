#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Language {
    Portuguese,
    English,
}

/// Select the locale before formatting, retaining compile-time format checks.
macro_rules! localized_format {
    ($language:expr, $pt:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        match $language {
            $crate::i18n::Language::Portuguese => format!($pt $(, $arg)*),
            $crate::i18n::Language::English => format!($en $(, $arg)*),
        }
    };
}

pub(crate) use localized_format;

pub fn detect_language() -> Language {
    for var in &["LANG", "LC_ALL", "LC_MESSAGES"] {
        if let Ok(val) = std::env::var(var) {
            let lower = val.to_lowercase();
            if lower.starts_with("pt") {
                return Language::Portuguese;
            }
        }
    }
    Language::English
}

pub mod msg {
    use super::Language;

    pub fn project_setup_help(lang: Language) -> &'static str {
        s(
            "Projetos não são varridos sem pastas configuradas. Rode `acari setup projects` para escolher as pastas (ou acari project setup <pasta>).",
            "Projects are not scanned without configured folders. Run `acari setup projects` to pick them (or acari project setup <directory>).",
            lang,
        )
    }

    pub fn project_suggestions_note(lang: Language) -> &'static str {
        s(
            "Sugestões abaixo não são adicionadas automaticamente:",
            "Suggestions below are not added automatically:",
            lang,
        )
    }

    pub fn project_not_scanned(lang: Language) -> &'static str {
        s(
            "Projetos: não varridos (nenhuma raiz configurada).",
            "Projects: not scanned (no roots configured).",
            lang,
        )
    }

    pub fn project_configure_shortcut(lang: Language) -> &'static str {
        s(
            "[p] Configurar raízes de projetos",
            "[p] Configure project roots",
            lang,
        )
    }

    pub fn project_roots_changed(lang: Language) -> &'static str {
        s(
            "Raízes atualizadas; este resultado não inclui uma varredura de projetos. Execute acari project para atualizar candidatos.",
            "Project roots changed; this result does not include a project scan. Run acari project to refresh candidates.",
            lang,
        )
    }

    pub fn estimate_caveat(lang: Language) -> &'static str {
        s(
            "Candidatos à limpeza, não economia garantida. Alvos perigosos exigem revisão; estimativas de comandos podem se sobrepor e não pertencem necessariamente a este volume.",
            "Cleanup candidates, not guaranteed savings. Dangerous targets require review; command estimates may overlap and need not belong to this volume.",
            lang,
        )
    }

    pub fn incomplete_scan(lang: Language) -> &'static str {
        s(
            "Varredura incompleta: {errors} erro(s); estimativa parcial.",
            "Incomplete scan: {errors} error(s); partial estimate.",
            lang,
        )
    }

    pub(crate) fn s(pt: &'static str, en: &'static str, lang: Language) -> &'static str {
        match lang {
            Language::Portuguese => pt,
            Language::English => en,
        }
    }

    pub fn scan_progress(lang: Language) -> &'static str {
        s(
            "[progresso] {name}: {size}, {files} arquivos",
            "[progress] {name}: {size}, {files} files",
            lang,
        )
    }

    pub fn target_done(lang: Language) -> &'static str {
        s(
            "[concluído] {name}: {size} em {files} arquivos",
            "[done] {name}: {size} across {files} files",
            lang,
        )
    }

    pub fn scan_finished(lang: Language) -> &'static str {
        s(
            "\nScan finalizado. Estimativa de candidatos: {total}",
            "\nScan finished. Candidate estimate: {total}",
            lang,
        )
    }

    pub fn no_targets_matched(lang: Language) -> &'static str {
        s(
            "Nenhum alvo corresponde aos filtros.",
            "No scan targets matched your filters.",
            lang,
        )
    }

    pub fn start_cleaning(lang: Language) -> &'static str {
        s(
            "Iniciando limpeza de {n} alvo(s)...",
            "Starting clean for {n} target(s)...",
            lang,
        )
    }

    pub fn start_dry_run(lang: Language) -> &'static str {
        s(
            "Iniciando simulação de limpeza para {n} alvo(s)...",
            "Starting dry-run clean for {n} target(s)...",
            lang,
        )
    }

    pub fn target_cleaned(lang: Language) -> &'static str {
        s(
            "[{mode}] {name}: {size_label}={reclaimed} removidos={removed} erros={errors}",
            "[{mode}] {name}: {size_label}={reclaimed} removed={removed} errors={errors}",
            lang,
        )
    }

    pub fn target_cleaned_with_errors(lang: Language) -> &'static str {
        s(
            "[{mode}] {name}: {size_label}={reclaimed} removidos={removed} erros={errors} (falhas de permissão ou exclusão detectadas)",
            "[{mode}] {name}: {size_label}={reclaimed} removed={removed} errors={errors} (permission or deletion failures detected)",
            lang,
        )
    }

    pub fn cleaning_finished(lang: Language) -> &'static str {
        s(
            "Limpeza concluída. Alvos: {n}, tamanho lógico removido: {size}, erros: {errors}",
            "Cleaning finished. Targets: {n}, logical size removed: {size}, errors: {errors}",
            lang,
        )
    }

    pub fn dry_run_finished(lang: Language) -> &'static str {
        s(
            "Simulação concluída. Alvos: {n}, tamanho estimado: {size} (não é promessa de espaço livre), erros: {errors}",
            "Dry-run cleaning finished. Targets: {n}, estimated size: {size} (not a promise of free space), errors: {errors}",
            lang,
        )
    }

    pub fn safety_refuse(lang: Language) -> &'static str {
        s(
            "Limpeza destrutiva recusada sem --yes. Use --clean --yes para prosseguir, ou --clean --dry-run.",
            "Refusing destructive clean without --yes. Use --clean --yes to proceed, or --clean --dry-run.",
            lang,
        )
    }

    pub fn tui_title(lang: Language) -> &'static str {
        s(
            "Acari Cleaner | Scanner de cache para macOS/Linux",
            "Acari Cleaner | macOS/Linux cache scanner",
            lang,
        )
    }

    pub fn tui_scanning_status(lang: Language) -> &'static str {
        s(
            "Escaneando em segundo plano...",
            "Scanning in background...",
            lang,
        )
    }

    pub fn tui_ready_status(lang: Language) -> &'static str {
        s(
            "Scan finalizado. Use ↑/↓, espaço para marcar e Enter para limpar.",
            "Scan finished. Use arrows, space to select, enter to clean.",
            lang,
        )
    }

    pub fn tui_no_selection(lang: Language) -> &'static str {
        s(
            "Nenhum alvo selecionado para limpeza.",
            "No targets selected for cleaning.",
            lang,
        )
    }

    pub fn tui_cleaning_status(lang: Language) -> &'static str {
        s(
            "Limpando alvos selecionados...",
            "Cleaning selected targets...",
            lang,
        )
    }

    pub fn tui_finished_status(lang: Language) -> &'static str {
        s(
            "Limpeza concluída: {done} alvos, {reclaimed} removidos (tamanho lógico), {errors} erros.",
            "Cleaning finished: {done} targets, {reclaimed} removed (logical size), {errors} errors.",
            lang,
        )
    }

    pub fn tui_finished_status_dry_run(lang: Language) -> &'static str {
        s(
            "Simulação concluída: {done} alvos, {reclaimed} estimados (tamanho lógico), {errors} erros.",
            "Dry run finished: {done} targets, {reclaimed} estimated (logical size), {errors} errors.",
            lang,
        )
    }

    /// Label of a per-target size: what was removed, or what a dry run estimates.
    pub fn target_size_label(lang: Language, dry_run: bool) -> &'static str {
        match (dry_run, lang) {
            (true, Language::Portuguese) => "estimado",
            (true, Language::English) => "estimated",
            (false, Language::Portuguese) => "tamanho_lógico",
            (false, Language::English) => "logical_size",
        }
    }

    /// "+1.2 GB" / "-3.0 MB" for a free-space change.
    pub fn signed_bytes(bytes: i128) -> String {
        let size =
            crate::domain::format_bytes(u64::try_from(bytes.unsigned_abs()).unwrap_or(u64::MAX));
        format!("{}{size}", if bytes < 0 { "-" } else { "+" })
    }

    /// One history entry for `acari history`. Sizes removed are logical;
    /// only the volume figures are recovered space.
    pub fn history_event(
        lang: Language,
        event: &crate::infrastructure::history::HistoryEvent,
    ) -> String {
        use crate::infrastructure::history::HistoryEvent;
        let pt = lang == Language::Portuguese;
        let unmeasured = if pt { "não medido" } else { "not measured" };
        let logical = |bytes: Option<u64>| match bytes {
            Some(b) => format!(
                "{} {}",
                crate::domain::format_bytes(b),
                if pt {
                    "removidos (tamanho lógico)"
                } else {
                    "removed (logical size)"
                }
            ),
            None => format!(
                "{} {unmeasured}",
                if pt {
                    "tamanho removido"
                } else {
                    "removed size"
                }
            ),
        };
        let volume = |change: Option<i128>| match change {
            Some(c) => signed_bytes(c),
            None => unmeasured.to_owned(),
        };
        match event {
            HistoryEvent::CleanCompleted {
                at,
                source,
                targets,
                removed_logical_bytes,
                volume_free_changes,
                errors,
            } => {
                let mut parts = vec![
                    at.clone(),
                    match source {
                        Some(source) => {
                            format!("{} ({source})", if pt { "limpeza" } else { "clean" })
                        }
                        None => (if pt { "limpeza" } else { "clean" }).to_owned(),
                    },
                ];
                if let Some(targets) = targets {
                    parts.push(format!(
                        "{targets} {}",
                        if pt { "alvo(s)" } else { "target(s)" }
                    ));
                }
                parts.push(logical(*removed_logical_bytes));
                for v in volume_free_changes {
                    parts.push(format!(
                        "{} {}: {}",
                        if pt {
                            "espaço livre em"
                        } else {
                            "free space on"
                        },
                        v.volume.display(),
                        volume(v.change_bytes)
                    ));
                }
                if let Some(errors) = errors {
                    parts.push(format!(
                        "{errors} {}",
                        if pt { "erro(s)" } else { "error(s)" }
                    ));
                }
                parts.join(" · ")
            }
            HistoryEvent::PathCleanup {
                at,
                path,
                removed_logical_bytes,
                volume_free_change_bytes,
                ..
            } => [
                crate::config::target_config::unix_secs_to_local(*at),
                path.display().to_string(),
                logical(Some(*removed_logical_bytes)),
                format!(
                    "{}: {}",
                    if pt {
                        "espaço livre no volume"
                    } else {
                        "volume free space"
                    },
                    volume(*volume_free_change_bytes)
                ),
            ]
            .join(" · "),
            HistoryEvent::Other { line } => line.clone(),
        }
    }

    /// "Volume free space: +1.2 GB" per touched volume; empty when none.
    pub fn volume_free_changes(
        lang: Language,
        changes: &[crate::domain::VolumeFreeChange],
    ) -> String {
        let parts: Vec<String> = changes
            .iter()
            .map(|change| {
                let value = match change.change_bytes {
                    Some(bytes) => {
                        let signed = signed_bytes(bytes);
                        let lag = if change.settled == Some(false) {
                            match lang {
                                Language::Portuguese => " (pode subir após o disco gravar)",
                                Language::English => " (may grow once the disk commits)",
                            }
                        } else {
                            ""
                        };
                        format!("{signed}{lag}")
                    }
                    None => match lang {
                        Language::Portuguese => "não medido".into(),
                        Language::English => "not measured".into(),
                    },
                };
                format!(
                    "{} ({}): {value}",
                    s("Espaço livre no volume", "Volume free space", lang),
                    change.volume.display()
                )
            })
            .collect();
        parts.join("; ")
    }

    pub fn tui_cancel_hint(lang: Language) -> &'static str {
        s(
            "Pressione q para cancelar o scan",
            "Press q to cancel scan",
            lang,
        )
    }

    pub fn sudo_terminal_cleaning(lang: Language) -> &'static str {
        s(
            "Executando com o terminal liberado:",
            "Running with the terminal restored:",
            lang,
        )
    }

    pub fn tui_error_title(lang: Language) -> &'static str {
        s("Falha na operação", "Operation failed", lang)
    }

    pub fn tui_error_dismiss(lang: Language) -> &'static str {
        s("Enter/Esc para fechar", "Enter/Esc to close", lang)
    }

    pub fn tui_rescan_hint(lang: Language) -> &'static str {
        s("Pressione r para re-escanear", "Press r to rescan", lang)
    }

    pub fn tui_cancelled_status(lang: Language) -> &'static str {
        s(
            "Scan cancelado pelo usuário.",
            "Scan cancelled by user.",
            lang,
        )
    }

    pub fn scanning_progress(lang: Language) -> &'static str {
        s("Escaneando {n}/{total}", "Scanning {n}/{total}", lang)
    }

    pub fn scan_done_progress(lang: Language) -> &'static str {
        s("Scan concluído: {size}", "Scan done: {size}", lang)
    }

    pub fn cleaning_progress(_lang: Language) -> &'static str {
        "Cleaning selected targets"
    }

    pub fn cleaning_progress_detail(lang: Language) -> &'static str {
        s("Limpando", "Cleaning", lang)
    }

    pub fn cleaning_cancel_requested(lang: Language) -> &'static str {
        s("Cancelamento solicitado", "Cancellation requested", lang)
    }

    pub fn cleaning_cancelled(lang: Language) -> &'static str {
        s("cancelada", "cancelled", lang)
    }

    pub fn cleaning_finished_progress(lang: Language) -> &'static str {
        s("Limpeza concluída", "Cleaning finished", lang)
    }

    pub fn target_added(lang: Language) -> &'static str {
        s("Alvo '{name}' adicionado.", "Target '{name}' added.", lang)
    }

    pub fn target_add_duplicate(lang: Language) -> &'static str {
        s(
            "Alvo '{name}' já existe. Use 'acari target remove' primeiro.",
            "Target '{name}' already exists. Use 'acari target remove' first.",
            lang,
        )
    }

    pub fn target_removed(lang: Language) -> &'static str {
        s("Alvo '{name}' removido.", "Target '{name}' removed.", lang)
    }

    pub fn target_not_found(lang: Language) -> &'static str {
        s(
            "Alvo '{name}' não encontrado na configuração.",
            "Target '{name}' not found in config.",
            lang,
        )
    }

    pub fn target_list_header(lang: Language) -> &'static str {
        s("Alvos personalizados:", "Custom targets:", lang)
    }

    pub fn target_list_empty(lang: Language) -> &'static str {
        s(
            "Nenhum alvo personalizado configurado. Use 'acari target add' para adicionar um.",
            "No custom targets configured. Use 'acari target add' to add one.",
            lang,
        )
    }

    pub fn target_list_builtin(lang: Language) -> &'static str {
        s("(embutido)", "(built-in)", lang)
    }

    pub fn target_list_custom(lang: Language) -> &'static str {
        s("(personalizado)", "(custom)", lang)
    }

    pub fn config_last_modified(lang: Language) -> &'static str {
        s(
            "Config modificado pela última vez em: {time}",
            "Config last modified: {time}",
            lang,
        )
    }

    pub fn config_updated_at(lang: Language) -> &'static str {
        s(
            "Config atualizado em: {time}",
            "Config updated at: {time}",
            lang,
        )
    }

    pub fn custom_targets_loaded(lang: Language) -> &'static str {
        s(
            "{n} alvo(s) personalizado(s) carregados do config (modificado em: {time})",
            "{n} custom target(s) loaded from config (modified: {time})",
            lang,
        )
    }

    pub fn target_path(lang: Language) -> &'static str {
        s("caminho: ", "path: ", lang)
    }

    pub fn target_desc(lang: Language) -> &'static str {
        s("desc: ", "desc: ", lang)
    }

    pub fn mode_execute(lang: Language) -> &'static str {
        s("EXECUÇÃO", "EXECUTE", lang)
    }

    pub fn mode_dry_run(lang: Language) -> &'static str {
        s("SIMULAÇÃO", "DRY-RUN", lang)
    }

    pub fn sorted_by_size(lang: Language) -> &'static str {
        s("Ordenado por tamanho", "Sorted by size", lang)
    }

    /// Suffix shown for broad targets whose nested targets cover part of
    /// their bytes (e.g. User Caches containing Homebrew Cache).
    pub fn bytes_remainder(lang: Language) -> &'static str {
        s("restante", "remainder", lang)
    }

    pub fn sort_bytes_desc(lang: Language) -> &'static str {
        s(
            "Ordenado: maior tamanho primeiro",
            "Sorted: largest first",
            lang,
        )
    }

    pub fn sort_bytes_asc(lang: Language) -> &'static str {
        s(
            "Ordenado: menor tamanho primeiro",
            "Sorted: smallest first",
            lang,
        )
    }

    pub fn sort_name_asc(lang: Language) -> &'static str {
        s("Ordenado: nome (A-Z)", "Sorted: name (A-Z)", lang)
    }

    pub fn sort_files_desc(lang: Language) -> &'static str {
        s(
            "Ordenado: mais arquivos primeiro",
            "Sorted: most files first",
            lang,
        )
    }

    pub fn confirm_prompt(lang: Language) -> &'static str {
        s(
            "Pressione y para confirmar ou n para cancelar",
            "Press y to confirm or n to cancel",
            lang,
        )
    }

    pub fn confirm_clean(lang: Language) -> &'static str {
        s(
            "Confirmar limpeza de {n} alvo(s) (total: {size})? [y/n]",
            "Confirm clean {n} target(s) (total: {size})? [y/n]",
            lang,
        )
    }

    pub fn confirm_dangerous(lang: Language) -> &'static str {
        s(
            "ATENÇÃO: {n} alvo(s) perigosos (total: {size}). Pressione y para confirmar ou n para cancelar",
            "WARNING: {n} dangerous target(s) (total: {size}). Press y to confirm or n to cancel",
            lang,
        )
    }

    pub fn panel_status(_lang: Language) -> &'static str {
        "Status"
    }

    pub fn panel_progress(_lang: Language) -> &'static str {
        "Progress"
    }

    pub fn panel_targets(lang: Language) -> &'static str {
        s(
            "Alvos (espaço: marcar, a: todos, s: ordenar, enter: limpar)",
            "Targets (space: toggle, a: all, s: sort, enter: clean)",
            lang,
        )
    }

    pub fn panel_footer(lang: Language) -> &'static str {
        s("Rodapé", "Footer", lang)
    }

    pub fn distro_info(lang: Language) -> &'static str {
        s("Detectado: {os}", "Detected: {os}", lang)
    }

    pub fn history_entry_cleaned(_lang: Language) -> &'static str {
        "Clean completed"
    }

    pub fn clean_execute_label(lang: Language) -> &'static str {
        s("limpo", "cleaned", lang)
    }

    pub fn clean_dry_run_label(lang: Language) -> &'static str {
        s("simulação", "dry-run", lang)
    }

    // --- project scan ---

    pub fn builtin_patterns_header(_lang: Language) -> &'static str {
        "Built-in patterns:"
    }

    pub fn custom_patterns_header(_lang: Language) -> &'static str {
        "Custom patterns:"
    }

    pub fn no_custom_patterns(_lang: Language) -> &'static str {
        "No custom patterns configured."
    }

    pub fn pattern_count(lang: Language) -> &'static str {
        s("{n} padrões no total", "{n} total built-in patterns", lang)
    }

    pub fn roots_header(_lang: Language) -> &'static str {
        "Project roots:"
    }

    pub fn no_roots_configured(lang: Language) -> &'static str {
        s(
            "Nenhum root de projeto configurado.",
            "No project roots configured.",
            lang,
        )
    }

    pub fn root_already_exists(lang: Language) -> &'static str {
        s(
            "Root '{path}' já existe.",
            "Root '{path}' already exists.",
            lang,
        )
    }

    pub fn root_added(lang: Language) -> &'static str {
        s("Root '{path}' adicionado.", "Root '{path}' added.", lang)
    }

    pub fn root_removed(lang: Language) -> &'static str {
        s("Root '{path}' removido.", "Root '{path}' removed.", lang)
    }

    pub fn root_not_found(lang: Language) -> &'static str {
        s(
            "Root '{path}' não encontrado.",
            "Root '{path}' not found.",
            lang,
        )
    }

    pub fn root_empty(lang: Language) -> &'static str {
        s("Caminho não pode ser vazio.", "Path cannot be empty.", lang)
    }

    pub fn pattern_is_builtin(lang: Language) -> &'static str {
        s(
            "'{pattern}' já é um padrão embutido.",
            "'{pattern}' is a built-in pattern.",
            lang,
        )
    }

    pub fn pattern_exists(lang: Language) -> &'static str {
        s(
            "Padrão '{pattern}' já existe nos custom patterns.",
            "Pattern '{pattern}' already added as custom.",
            lang,
        )
    }

    pub fn pattern_added(lang: Language) -> &'static str {
        s(
            "Padrão '{pattern}' adicionado.",
            "Pattern '{pattern}' added.",
            lang,
        )
    }

    pub fn pattern_removed(lang: Language) -> &'static str {
        s(
            "Padrão '{pattern}' removido.",
            "Pattern '{pattern}' removed.",
            lang,
        )
    }

    pub fn pattern_not_found(lang: Language) -> &'static str {
        s(
            "Padrão '{pattern}' não encontrado.",
            "Pattern '{pattern}' not found.",
            lang,
        )
    }

    pub fn patterns_cleared(lang: Language) -> &'static str {
        s(
            "{n} padrão(s) custom removido(s).",
            "{n} custom pattern(s) removed.",
            lang,
        )
    }

    pub fn no_junk_found(lang: Language) -> &'static str {
        s(
            "Nenhum diretório de lixo encontrado.",
            "No junk directories found.",
            lang,
        )
    }

    pub fn junk_found(lang: Language) -> &'static str {
        s(
            "{n} diretório(s) de lixo encontrados.",
            "Found {n} junk directory(ies).",
            lang,
        )
    }

    // --- project TUI ---

    pub fn project_tui_title(lang: Language) -> &'static str {
        s(
            "Acari — Gerenciador de Lixo de Projetos",
            "Acari — Project Junk Manager",
            lang,
        )
    }

    pub fn project_panel_title(lang: Language) -> &'static str {
        s("Gerenciador", "Manager", lang)
    }

    pub fn project_builtin_label(lang: Language) -> &'static str {
        s("Embutidos", "Built-in", lang)
    }

    pub fn project_patterns(_lang: Language) -> &'static str {
        "patterns"
    }

    pub fn project_custom_label(lang: Language) -> &'static str {
        s("Personalizados", "Custom", lang)
    }

    pub fn project_patterns_title(lang: Language) -> &'static str {
        s("Padrões de Diretórios", "Directory Patterns", lang)
    }

    pub fn project_roots_title(lang: Language) -> &'static str {
        s("Roots de Projetos", "Project Roots", lang)
    }

    pub fn project_action_scan(lang: Language) -> &'static str {
        s("Escanear", "Scan", lang)
    }

    pub fn project_action_dry_run(lang: Language) -> &'static str {
        s("Simular", "Dry-run check", lang)
    }

    pub fn project_action_add_pattern(lang: Language) -> &'static str {
        s("Add pattern", "Add pattern", lang)
    }

    pub fn project_action_add_root(lang: Language) -> &'static str {
        s("Add root", "Add root", lang)
    }

    pub fn project_action_remove(lang: Language) -> &'static str {
        s("Remover selecionado", "Remove selected", lang)
    }

    pub fn project_action_switch(lang: Language) -> &'static str {
        s("Alternar foco", "Switch focus", lang)
    }

    pub fn project_action_quit(lang: Language) -> &'static str {
        s("Sair", "Quit", lang)
    }

    pub fn project_actions_title(lang: Language) -> &'static str {
        s("Ações", "Actions", lang)
    }

    pub fn project_prompt_pattern(lang: Language) -> &'static str {
        s("Digite o nome do padrão:", "Enter pattern name:", lang)
    }

    pub fn project_prompt_root(lang: Language) -> &'static str {
        s("Digite o caminho do root:", "Enter root path:", lang)
    }

    pub fn project_empty_pattern(lang: Language) -> &'static str {
        s(
            "Nome do padrão não pode ser vazio.",
            "Pattern name cannot be empty.",
            lang,
        )
    }

    pub fn starting_scan(lang: Language) -> &'static str {
        s("Iniciando scan...", "Starting scan...", lang)
    }

    pub fn starting_dry_run(lang: Language) -> &'static str {
        s("Iniciando simulação...", "Starting dry-run...", lang)
    }

    pub fn project_hint_add_root(lang: Language) -> &'static str {
        s("Pressione [p] para adicionar", "Press [p] to add one", lang)
    }

    pub fn project_hint_add_pattern(lang: Language) -> &'static str {
        s(
            "Nenhum padrão custom — pressione [a] para adicionar ou use os built-in",
            "No custom patterns — press [a] to add or use the built-in ones",
            lang,
        )
    }

    pub fn pattern_invalid_name(lang: Language) -> &'static str {
        s(
            "Nome inválido: não pode conter /, \\, .., e deve ter no máximo 64 caracteres.",
            "Invalid name: no /, \\, .. allowed, max 64 chars.",
            lang,
        )
    }

    pub fn confirm_remove_pattern(lang: Language) -> &'static str {
        s(
            "Remover '{pattern}'? [y/n]",
            "Remove '{pattern}'? [y/n]",
            lang,
        )
    }

    pub fn pattern_layout_label(lang: Language) -> &'static str {
        s("embutido", "built-in", lang)
    }

    pub fn custom_layout_label(lang: Language) -> &'static str {
        s("custom", "custom", lang)
    }

    pub fn history_empty(lang: Language) -> &'static str {
        s(
            "Nenhuma entrada de histórico de limpeza encontrada.",
            "No cleanup history entries found.",
            lang,
        )
    }

    pub fn history_header(lang: Language) -> &'static str {
        s("Histórico de limpeza:", "Cleanup history:", lang)
    }

    pub fn history_cleared(lang: Language) -> &'static str {
        s(
            "Histórico de limpeza limpo.",
            "Cleanup history cleared.",
            lang,
        )
    }

    pub fn history_clear_error(lang: Language) -> &'static str {
        s(
            "Falha ao limpar o histórico: {err}",
            "Failed to clear history: {err}",
            lang,
        )
    }

    pub fn df_title(lang: Language) -> &'static str {
        s("Visão geral do disco:", "Disk overview:", lang)
    }

    pub fn df_device(lang: Language) -> &'static str {
        s("Dispositivo/Volume:", "Device/Volume:", lang)
    }

    pub fn df_total(lang: Language) -> &'static str {
        s("Total:", "Total:", lang)
    }

    pub fn df_used(lang: Language) -> &'static str {
        s("Usado:", "Used:", lang)
    }

    pub fn df_free(lang: Language) -> &'static str {
        s("Livre:", "Free:", lang)
    }

    pub fn df_usage(lang: Language) -> &'static str {
        s("Uso:", "Usage:", lang)
    }

    pub fn df_purgeable(lang: Language) -> &'static str {
        s("Espaço purgável (APFS):", "Purgeable (APFS):", lang)
    }

    pub fn df_unavailable(lang: Language) -> &'static str {
        s(
            "Não foi possível obter informações de espaço do volume.",
            "Could not read volume space information.",
            lang,
        )
    }

    pub fn df_breakdown_scanning(lang: Language) -> &'static str {
        s(
            "Estimando candidatos à limpeza (pode demorar)...",
            "Estimating cleanup candidates (this may take a while)...",
            lang,
        )
    }

    pub fn df_breakdown_title(lang: Language) -> &'static str {
        s(
            "Estimativas por origem (não somar como espaço livre):",
            "Estimates by source (do not add as free space):",
            lang,
        )
    }

    pub fn df_breakdown_junk_targets(lang: Language) -> &'static str {
        s(
            "Candidatos (alvos do acari, blocos alocados e estimativas de comandos):",
            "Candidates (acari targets, allocated blocks and command estimates):",
            lang,
        )
    }

    pub fn df_breakdown_junk_projects(lang: Language) -> &'static str {
        s(
            "Candidatos (projetos, blocos alocados):",
            "Candidates (projects, allocated blocks):",
            lang,
        )
    }

    pub fn df_breakdown_others(lang: Language) -> &'static str {
        s("Outros:", "Others:", lang)
    }

    pub fn du_title(lang: Language) -> &'static str {
        s(
            "Maiores diretórios em {path} (mínimo {min}):",
            "Largest directories under {path} (minimum {min}):",
            lang,
        )
    }

    pub fn du_empty(lang: Language) -> &'static str {
        s(
            "Nenhum diretório acima do tamanho mínimo.",
            "No directory above the minimum size.",
            lang,
        )
    }
}
