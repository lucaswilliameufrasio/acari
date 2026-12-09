use acari::i18n::{Language, msg};

pub(super) fn run_history(clear: bool, json: bool, lang: Language) {
    use acari::infrastructure::history;

    let entries = history::read_entries();
    let events: Vec<history::HistoryEvent> = entries
        .iter()
        .map(|line| history::parse_entry(line))
        .collect();
    if json {
        println!("{}", serde_json::json!({ "events": events }));
    } else if entries.is_empty() {
        println!("{}", msg::history_empty(lang));
    } else {
        println!("{}", msg::history_header(lang));
        for event in &events {
            println!("  {}", msg::history_event(lang, event));
        }
    }

    if clear {
        if let Err(e) = history::clear() {
            eprintln!(
                "{}",
                msg::history_clear_error(lang).replace("{err}", &e.to_string())
            );
        } else if json {
            // stdout must stay a single JSON document for automated readers.
            eprintln!("{}", msg::history_cleared(lang));
        } else {
            println!("{}", msg::history_cleared(lang));
        }
    }
}
