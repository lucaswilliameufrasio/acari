use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::{
    Theme, ThemeMode,
    button::{Button, ButtonVariants},
    input::{InputEvent, InputState},
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, Div, ElementId, Entity, FocusHandle, Focusable,
    InteractiveElement, PathPromptOptions, Render, SharedString, Stateful,
    StatefulInteractiveElement, TestSupportExt, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, px, rgb, size,
};

use super::desktop_core::{DesktopCore, Page};
use crate::application::launcher::APP_ID;

mod charts;
mod cleanup;
mod disk;
#[cfg(target_os = "linux")]
mod display;
mod projects;

#[cfg(test)]
mod tests;

const TITLE: &str = "Acarí — Disk Analyzer";
const BACKGROUND: u32 = 0x181d21;
const PANEL: u32 = 0x1f262a;
const TEXT: u32 = 0xe4e9e7;
const MUTED: u32 = 0xaebdb8;
const ACCENT: u32 = 0x90dbc3;
const WARNING: u32 = 0xffd781;
const ERROR: u32 = 0xffa4a4;

fn configure(cx: &mut App) {
    gpui_kit::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_size = px(15.);
        theme.colors.background = rgb(BACKGROUND).into();
        theme.colors.foreground = rgb(TEXT).into();
        theme.colors.selection = rgb(0x265b53).into();
        theme.colors.ring = rgb(ACCENT).into();
        theme.colors.button_primary = rgb(0x265b53).into();
        theme.colors.button_primary_hover = rgb(0x317166).into();
        theme.colors.button_primary_active = rgb(0x204e47).into();
        theme.colors.button_primary_foreground = rgb(TEXT).into();
    });
}

pub fn run_desktop() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let environment = display::detect()?;

    let startup_error = Rc::new(RefCell::new(None));
    let response = Rc::clone(&startup_error);
    let application = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // The initial GPUI connection panics on failure. A windowing request reports
    // connection errors, including a server that stops after the socket probe.
    #[cfg(target_os = "linux")]
    let application = application.with_windowing(gpui_kit::WindowingRequest::Headless);
    application.run(move |cx| {
        #[cfg(target_os = "linux")]
        {
            let connection =
                cx.request_windowing(gpui_kit::WindowingRequest::Windowed(environment));
            cx.spawn(async move |cx| {
                let connected = connection.await;
                cx.update(|cx| {
                    if let Err(error) = connected {
                        // The session exists but refused us: keep the cause.
                        *response.borrow_mut() =
                            Some(anyhow::anyhow!("{:#}: {error:#}", display::no_session()));
                        cx.quit();
                    } else if cx.displays().is_empty() {
                        *response.borrow_mut() = Some(display::no_session());
                        cx.quit();
                    } else {
                        open_desktop(&response, cx);
                    }
                });
            })
            .detach();
        }
        #[cfg(not(target_os = "linux"))]
        open_desktop(&response, cx);
    });
    match startup_error.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn open_desktop(startup_error: &RefCell<Option<anyhow::Error>>, cx: &mut App) {
    configure(cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.into()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1120.), px(760.)),
            cx,
        ))),
        window_min_size: Some(size(px(760.), px(520.))),
        icon: image::load_from_memory(crate::application::launcher::ICON_PNG_256)
            .ok()
            .map(|image| Arc::new(image.into_rgba8())),
        ..Default::default()
    };
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    match gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| {
            let mut desktop = Desktop::new(DesktopCore::default(), window, cx);
            desktop.home = dirs::home_dir();
            desktop
        })
    }) {
        Ok(_) => cx.activate(true),
        Err(error) => {
            if cfg!(target_os = "macos") {
                // AppKit can terminate the process inside quit.
                eprintln!("Error: {error:#}");
                std::process::exit(1);
            }
            *startup_error.borrow_mut() = Some(error);
            cx.quit();
        }
    }
}

#[derive(Clone, Copy)]
enum FolderInput {
    Disk,
    Projects,
}

struct Desktop {
    core: DesktopCore,
    path: Entity<InputState>,
    project_path: Entity<InputState>,
    disk_filter: Entity<InputState>,
    cleanup_filter: Entity<InputState>,
    focus: FocusHandle,
    confirmation_focus: FocusHandle,
    home: Option<std::path::PathBuf>,
    show_mounts: bool,
    show_failures: bool,
    disk_page: usize,
    picker_open: bool,
    picker_error: Option<String>,
    _subscriptions: Vec<gpui_kit::Subscription>,
}

impl Desktop {
    fn new(core: DesktopCore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(core.path.clone())
                .placeholder(core.text("Caminho da pasta ou volume", "Folder or volume path"))
        });
        let project_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(core.text("Pasta de projetos", "Project folder"))
        });
        let disk_filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(core.text(
                "Filtrar itens deste diretório…",
                "Filter items in this directory…",
            ))
        });
        let cleanup_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(core.text("Filtrar por nome ou caminho", "Filter by name or path"))
        });
        let subscriptions = vec![
            cx.subscribe_in(&disk_filter, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.core.search = input.read(cx).value().to_string();
                    this.disk_page = 0;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&cleanup_filter, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.core.cleanup_search = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
        ];
        Self {
            core,
            path,
            project_path,
            disk_filter,
            cleanup_filter,
            focus: cx.focus_handle(),
            confirmation_focus: cx.focus_handle(),
            home: None,
            show_mounts: false,
            show_failures: false,
            disk_page: 0,
            picker_open: false,
            picker_error: None,
            _subscriptions: subscriptions,
        }
    }

    fn choose_folder(&mut self, field: FolderInput, window: &Window, cx: &mut Context<Self>) {
        self.picker_open = true;
        self.picker_error = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.t("Escolher pasta…", "Choose folder…").into()),
        });
        // A window context is needed to update the text input when the picker returns.
        let input = match field {
            FolderInput::Disk => self.path.clone(),
            FolderInput::Projects => self.project_path.clone(),
        };
        let handle = window.window_handle();
        cx.spawn(async move |weak, cx| {
            let outcome = paths.await;
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.update(cx, |view, cx| {
                view.picker_open = false;
                match outcome {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            let value = path.display().to_string();
                            let _ = handle.update(cx, |_, window, cx| {
                                input.update(cx, |state, cx| state.set_value(value, window, cx));
                            });
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        view.picker_error = Some(format!(
                            "{}: {error}",
                            view.t(
                                "Não foi possível escolher a pasta",
                                "Could not choose folder"
                            )
                        ));
                    }
                    Err(_) => {
                        view.picker_error = Some(
                            view.t(
                                "Seleção de pasta indisponível. Digite o caminho.",
                                "Folder selection unavailable. Type the path instead.",
                            )
                            .into(),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn t(&self, pt: &'static str, en: &'static str) -> &'static str {
        self.core.text(pt, en)
    }

    fn action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &Context<Self>,
        apply: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id)
            .label(label)
            .min_h(px(32.))
            .px(px(12.))
            .disabled(!enabled)
            .on_click(cx.listener(move |view, _, window, cx| {
                let was_busy = view.core.busy();
                apply(view, window, cx);
                if !was_busy && view.core.busy() {
                    view.watch_workers(cx);
                }
                cx.notify();
            }))
    }

    fn watch_workers(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let Some(view) = weak.upgrade() else {
                    break;
                };
                if !view.update(cx, |view, cx| {
                    view.core.poll();
                    cx.notify();
                    view.core.busy()
                }) {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.core.cancel_workers();
    }
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .text_size(px(15.));
        // The review is the only active surface while confirmation is pending.
        if self.core.confirm_clean {
            return root
                .justify_center()
                .p(px(18.))
                .child(self.confirmation(cx))
                .into_any_element();
        }
        let mut toolbar = row().p(px(12.)).bg(rgb(PANEL)).child(heading("Acarí"));
        for (id, label, page) in [
            (
                "disk-tab",
                self.t("Análise de disco", "Disk analysis"),
                Page::Disk,
            ),
            ("cleanup-tab", self.t("Limpeza", "Cleanup"), Page::Cleanup),
            (
                "projects-tab",
                self.t("Projetos / raízes", "Projects / roots"),
                Page::Projects,
            ),
        ] {
            let active = self.core.page == page;
            let button = self.action(id, label, true, cx, move |view, _, _| {
                view.core.page = page;
                view.picker_error = None;
            });
            toolbar = toolbar.child(if active { button.primary() } else { button });
        }
        if self.core.project_config.project_scan.roots.is_empty() {
            toolbar = toolbar.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(WARNING))
                    .child(crate::i18n::msg::project_not_scanned(self.core.language)),
            );
        }

        let content: AnyElement = match self.core.page {
            Page::Disk => self.disk(cx).into_any_element(),
            Page::Cleanup => self.cleanup(cx).into_any_element(),
            Page::Projects => self.projects(cx).into_any_element(),
        };
        root.id("desktop")
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|view, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape"
                        && view.core.page == Page::Disk
                        && !view.path.read(cx).focus_handle(cx).is_focused(window)
                        && !view
                            .disk_filter
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                    {
                        view.core.up();
                        view.disk_page = 0;
                        cx.notify();
                    }
                }),
            )
            .child(toolbar)
            .when_some(self.picker_error.clone(), |root, error| {
                root.child(div().px_4().text_color(rgb(ERROR)).child(error))
            })
            .child(content)
            .into_any_element()
    }
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(12.))
}

fn column() -> Div {
    div().flex().flex_col().gap(px(10.))
}

fn heading(text: impl Into<SharedString>) -> Div {
    div().text_size(px(24.)).font_semibold().child(text.into())
}

fn panel() -> Div {
    column().bg(rgb(PANEL)).rounded(px(6.)).p(px(12.))
}

fn scroll(id: &'static str) -> Stateful<Div> {
    column().id(id).flex_1().min_h_0().overflow_y_scroll()
}
