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

/// The window toolkit panics if it cannot connect.
pub fn check_wayland() -> Result<(), String> {
    // This socket serves one connection, which the window needs.
    if std::env::var_os("WAYLAND_SOCKET").is_none() {
        Connection::connect_to_env().map_err(|_| NO_WAYLAND)?;
    }
    Ok(())
}

/// A connection to a compositor that can show the Overlay.
pub fn connect_overlay() -> Result<Connection, String> {
    let connection = Connection::connect_to_env().map_err(|_| NO_WAYLAND)?;
    let (globals, _) = registry_queue_init::<Globals>(&connection).map_err(|_| NO_WAYLAND)?;
    let is_layer_shell = |global: &Global| global.interface == "zwlr_layer_shell_v1";
    if !(globals.contents()).with_list(|globals| globals.iter().any(is_layer_shell)) {
        return Err(NO_LAYER_SHELL.into());
    }
    Ok(connection)
}
