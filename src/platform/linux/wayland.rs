use wayland_client::globals::{Global, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{Event, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

const NO_WAYLAND: &str = "Rimkey needs a Wayland session, but cannot connect to one.";
const NO_LAYER_SHELL: &str = "Rimkey cannot work on this desktop, because it has no Wayland layer \
     shell (zwlr_layer_shell_v1) for the Overlay.";

struct Globals;

impl Dispatch<WlRegistry, GlobalListContents> for Globals {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The window toolkits panic if they cannot connect.
pub fn check_wayland(overlay: bool) -> Result<(), String> {
    // This socket serves one connection, which the window needs.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return Ok(());
    }
    let connection = Connection::connect_to_env().map_err(|_| NO_WAYLAND)?;
    let (globals, _) = registry_queue_init::<Globals>(&connection).map_err(|_| NO_WAYLAND)?;
    let layer_shell = |globals: &[Global]| {
        let mut names = globals.iter().map(|global| &global.interface);
        names.any(|name| name == "zwlr_layer_shell_v1")
    };
    if overlay && !globals.contents().with_list(layer_shell) {
        return Err(NO_LAYER_SHELL.into());
    }
    Ok(())
}
