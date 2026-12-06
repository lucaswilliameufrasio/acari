use crate::domain::CleanTarget;
use crate::i18n::{Language, localized_format, msg::s};

pub(in crate::ui) fn cleanup_matches(row: &(CleanTarget, u64, u64, bool), query: &str) -> bool {
    let query = query.trim();
    query.is_empty()
        || row.0.name.to_lowercase().contains(&query.to_lowercase())
        || row.0.path.to_lowercase().contains(&query.to_lowercase())
}

pub(in crate::ui) fn cleanup_metrics_label(
    target: &CleanTarget,
    bytes: u64,
    entries: u64,
    scan_incomplete: bool,
    lang: Language,
) -> String {
    let size = crate::domain::format_bytes(bytes);
    if target.is_command() {
        if scan_incomplete {
            return s(
                "estimativa indisponível · consulta incompleta",
                "estimate unavailable · incomplete query",
                lang,
            )
            .into();
        }
        if target.name == "Time Machine Local Snapshots" && (bytes > 0 || entries > 0) {
            return localized_format!(
                lang,
                "estimativa indicativa (máx. solicitado) {size} · {entries} snapshots",
                "indicative estimate (requested maximum) {size} · {entries} snapshots"
            );
        }
        if target.name == "Apt Autoremove" && (bytes > 0 || entries > 0) {
            return localized_format!(
                lang,
                "estimativa aproximada {size} · {entries} pacotes",
                "approximate estimate {size} · {entries} packages"
            );
        }
        if target.name == "Journalctl Vacuum" && (bytes > 0 || entries > 0) {
            return localized_format!(
                lang,
                "estimativa máxima indicativa {size} · arquivos arquivados apenas",
                "indicative maximum estimate {size} · archived files only"
            );
        }
        if target.name == "iOS Simulators Reset" && (bytes > 0 || entries > 0) {
            return localized_format!(
                lang,
                "dados encontrados {size} · liberação real pode variar · {entries} arquivos",
                "data found {size} · actual recovery may vary · {entries} files"
            );
        }
        if bytes == 0 && entries == 0 {
            s(
                "nenhum item ou espaço recuperável (estimativa válida: 0 bytes)",
                "no items or recoverable space (valid estimate: 0 bytes)",
                lang,
            )
            .into()
        } else {
            localized_format!(
                lang,
                "estimativa {size} · {entries} itens",
                "estimate {size} · {entries} items"
            )
        }
    } else if std::fs::symlink_metadata(target.resolved_path())
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        s(
            "1 link simbólico · destino preservado · bytes do destino não contabilizados",
            "1 symbolic link · destination preserved · destination bytes excluded",
            lang,
        )
        .into()
    } else if scan_incomplete {
        localized_format!(
            lang,
            "estimativa parcial · {size} · {entries} arquivos",
            "partial estimate · {size} · {entries} files"
        )
    } else {
        localized_format!(
            lang,
            "{size} · {entries} arquivos",
            "{size} · {entries} files"
        )
    }
}

pub(in crate::ui) fn cleanup_scope_label(target: &CleanTarget, lang: Language) -> &'static str {
    if target.is_command() {
        return s(
            "operação do sistema/comando; sem remoção direta de caminhos exibidos",
            "system operation/command; displayed paths are not removed directly",
            lang,
        );
    }
    let (pt, en) = match std::fs::symlink_metadata(target.resolved_path()) {
        Ok(metadata) if metadata.file_type().is_symlink() => (
            "o link simbólico será removido; o destino será preservado",
            "the symbolic link will be removed; its destination will be preserved",
        ),
        Ok(metadata) if metadata.is_dir() && target.delete_entire => (
            "todo o conteúdo e a pasta raiz serão removidos",
            "all contents and the root folder will be removed",
        ),
        Ok(metadata) if metadata.is_dir() => (
            "o conteúdo será removido; a pasta raiz será preservada",
            "the contents will be removed; the root folder will be preserved",
        ),
        Ok(_) => (
            "o arquivo-alvo será removido",
            "the target file will be removed",
        ),
        Err(_) => (
            "o caminho não existe; nada será removido",
            "the path does not exist; nothing will be removed",
        ),
    };
    s(pt, en, lang)
}
