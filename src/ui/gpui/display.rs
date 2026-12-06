use std::os::unix::net::UnixStream;
use std::path::Path;

use gpui_kit::GraphicalEnvironment;

pub(super) fn detect() -> anyhow::Result<GraphicalEnvironment> {
    let mut environment = GraphicalEnvironment::detect();
    // GPUI consumes this at startup. Carry it over to the windowing request
    // so a Wayland launcher can still give the first window focus.
    environment.activation_token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|token| !token.is_empty());
    reachable_environment(environment, Path::new("/tmp/.X11-unix")).ok_or_else(no_session)
}

pub(super) fn no_session() -> anyhow::Error {
    anyhow::anyhow!(crate::i18n::msg::s(
        "Nenhuma sessão gráfica encontrada. Abra o Acarí a partir do desktop.",
        "No graphical session found. Launch Acarí from the desktop.",
        crate::i18n::detect_language(),
    ))
}

fn reachable_environment(
    mut environment: GraphicalEnvironment,
    x11_socket_dir: &Path,
) -> Option<GraphicalEnvironment> {
    environment.wayland_display = environment.wayland_display.filter(|name| {
        if name.is_empty() {
            return false;
        }
        let socket = Path::new(name);
        if socket.is_absolute() {
            return UnixStream::connect(socket).is_ok();
        }
        environment.xdg_runtime_dir.as_ref().is_some_and(|dir| {
            Path::new(dir).is_absolute() && UnixStream::connect(Path::new(dir).join(socket)).is_ok()
        })
    });
    environment.x11_display = environment.x11_display.filter(|display| {
        let Some((host, number)) = display.to_str().and_then(|value| value.rsplit_once(':')) else {
            return false;
        };
        let (number, screen) = number.split_once('.').unwrap_or((number, "0"));
        let (Ok(number), Ok(_)) = (number.parse::<u16>(), screen.parse::<u16>()) else {
            return false;
        };
        match host {
            "" | "unix" | "unix/" => {
                UnixStream::connect(x11_socket_dir.join(format!("X{number}"))).is_ok()
                    || abstract_x11_socket(number)
            }
            // Leave network/SSH-forwarded displays to GPUI; do not probe TCP.
            _ => true,
        }
    });
    if environment.wayland_display.is_none() && environment.x11_display.is_none() {
        return None;
    }
    Some(environment)
}

/// libxcb also reaches local X servers through Linux's abstract socket
/// namespace, which works when /tmp is private (sandboxes, PrivateTmp).
fn abstract_x11_socket(number: u16) -> bool {
    use std::os::linux::net::SocketAddrExt;
    std::os::unix::net::SocketAddr::from_abstract_name(format!("/tmp/.X11-unix/X{number}"))
        .is_ok_and(|address| UnixStream::connect_addr(&address).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn validates_local_display_sockets_and_leaves_remote_displays_to_gpui() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut environment = GraphicalEnvironment {
            wayland_display: Some("wayland-1".into()),
            xdg_runtime_dir: Some(dir.into()),
            x11_display: Some(":99.0".into()),
            ..Default::default()
        };
        // A regular file and a stale socket must both be rejected.
        let wayland = dir.join("wayland-1");
        std::fs::write(&wayland, b"not a socket").unwrap();
        let x11 = dir.join("X99");
        drop(UnixListener::bind(&x11).unwrap());
        assert!(reachable_environment(environment.clone(), dir).is_none());

        std::fs::remove_file(&x11).unwrap();
        let _x11 = UnixListener::bind(x11).unwrap();
        let valid = reachable_environment(environment.clone(), dir).unwrap();
        assert_eq!(valid.x11_display, environment.x11_display);
        assert!(valid.wayland_display.is_none());

        std::fs::remove_file(&wayland).unwrap();
        let _wayland = UnixListener::bind(wayland).unwrap();
        environment.x11_display = Some(":invalid".into());
        let valid = reachable_environment(environment.clone(), dir).unwrap();
        assert_eq!(valid.wayland_display, environment.wayland_display);
        assert!(valid.x11_display.is_none());

        environment.wayland_display = None;
        environment.x11_display = Some("localhost:10.0".into());
        let valid = reachable_environment(environment.clone(), dir).unwrap();
        assert_eq!(valid.x11_display, environment.x11_display);
    }
}
