use acari::domain::format_bytes;
use acari::infrastructure::disk_scan::{self, DiskNode};
use rune::{AppSpec, Cx, El, col, el, text};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

#[derive(Default)]
struct State {
    root: Option<PathBuf>,
    scan: Option<(Arc<AtomicBool>, mpsc::Receiver<std::io::Result<DiskNode>>)>,
    tree: Option<DiskNode>,
    route: Vec<usize>,
    status: String,
}

fn button(label: String, press: impl Fn(&mut State) + 'static) -> El {
    el().key(label.clone())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .on_press(press)
        .child(text(label))
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let mut panel = col()
        .w_full()
        .h_full()
        .gap(8.0)
        .child(text("Acarí · Rune"))
        .child(text(s.root.as_ref().map_or_else(
            || "Choose a directory".into(),
            |p| p.display().to_string(),
        )))
        .child(text(s.status.clone()));
    if s.scan.is_some() {
        return panel.child(button("Cancel".into(), |s| {
            if let Some((cancel, _)) = &s.scan {
                cancel.store(true, Ordering::Relaxed);
            }
        }));
    }
    panel = panel.child(button("Choose folder".into(), |s| {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            s.root = Some(path);
            s.tree = None;
            s.route.clear();
            s.status.clear();
        }
    }));
    if s.root.is_some() {
        panel = panel.child(button("Scan".into(), |s| {
            let Some(path) = s.root.clone() else { return };
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            s.scan = Some((cancel.clone(), rx));
            s.status = "Scanning…".into();
            s.route.clear();
            s.tree = None;
            std::thread::spawn(move || {
                let _ = tx.send(disk_scan::scan_tree_cancellable(&path, None, Some(cancel)));
            });
        }));
    }
    if let Some(mut node) = s.tree.as_ref() {
        for &i in &s.route {
            node = &node.children[i];
        }
        panel = panel.child(text(node.path.display().to_string()));
        if !s.route.is_empty() {
            panel = panel.child(button("Parent".into(), |s| {
                s.route.pop();
            }));
        }
        for (i, n) in node.children.iter().enumerate().take(50) {
            let title = format!("{} · {}", n.name, format_bytes(n.allocated_bytes));
            panel = if n.is_dir {
                panel.child(button(title, move |s| s.route.push(i)))
            } else {
                panel.child(text(title))
            };
        }
    }
    panel
}

fn main() {
    rune::run(AppSpec::<State> {
        poll: Some(|s, _, tx| {
            let Some((_, rx)) = &s.scan else { return false };
            match rx.try_recv() {
                Ok(Ok(tree)) => {
                    s.tree = Some(tree);
                    s.status = "Scan complete".into();
                }
                Ok(Err(e)) => s.status = e.to_string(),
                Err(mpsc::TryRecvError::Disconnected) => s.status = "Worker disconnected".into(),
                Err(mpsc::TryRecvError::Empty) => {
                    tx.wake_after(Duration::from_millis(50));
                    return false;
                }
            }
            s.scan = None;
            true
        }),
        ..AppSpec::new("Acarí disk preview", (720.0, 520.0), State::default, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn press(rt: &mut Runtime<State>, key: &str) {
        rt.frame(0.0);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing visible control: {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn selected_folder_can_be_scanned_navigated_and_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("child")).unwrap();
        std::fs::write(dir.path().join("child/file"), "fixture").unwrap();
        let state = State {
            root: Some(dir.path().to_owned()),
            ..Default::default()
        };
        let mut runtime = Runtime::new(
            state,
            view,
            (720., 520.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        press(&mut runtime, "Scan");
        let (_, rx) = runtime.state.scan.take().unwrap();
        let tree = rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        let key = format!("child · {}", format_bytes(tree.children[0].allocated_bytes));
        runtime.update(|s, _| s.tree = Some(tree));
        press(&mut runtime, &key);
        assert_eq!(runtime.state.route, vec![0]);
        press(&mut runtime, "Parent");
        assert!(runtime.state.route.is_empty());
        press(&mut runtime, "Scan");
        press(&mut runtime, "Cancel");
        assert!(
            runtime
                .state
                .scan
                .as_ref()
                .unwrap()
                .0
                .load(Ordering::Relaxed)
        );
    }
}
