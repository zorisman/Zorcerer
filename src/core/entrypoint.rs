//! Foundation for loading our plugin loader into a TF2 dedicated server as
//! a Valve Server Plugin (VSP) - the same, Valve-documented mechanism
//! Metamod:Source itself uses to get loaded, rather than substituting or
//! LD_PRELOAD-wrapping server.so/engine.so.
//!
//! Engine-side indices and version strings come from exactly one place:
//! codegen_generated/engine_indexes.zig. Its producer,
//! build/EngineIndexesGenerator.zig, runs during the build: the analyzer
//! adapter feeds it the C++ analyzer's stdout, and it writes the generated
//! file directly. Nothing in this file hand-maintains an index or a
//! version string of its own.
//!
//! Engine version handling in `load` no longer needs the removed
//! src/analyzers/EngineVersions.zig: the engine server interface is
//! probed directly against the version strings the codegen module knows
//! (see engine_interface_versions), and the version check in load()
//! refuses every build whose answered string does not equal the one the
//! codegen indices were generated for. That leaves the version probe
//! reduced to "which string answered" - the part the removed module used
//! to own.
//!
//! The plugin manager itself runs in a forked child process. `load` forks it
//! through `fork_child`, the child loads the plugins (`plugin_manager_child`) and
//! reports over a socket pair, and this process consumes that report through
//! `json_listener`. The child then serves VSP callback events through the
//! manager's own listener (`plugin_manager::listen_for_events`).
//!
//! Messages are framed JSON-RPC 2.0 messages (see src/ipc). Child log lines
//! travel as `stderr` notifications. The callbacks send a request named after
//! the event and receive a JSON-RPC result carrying the event name (or an
//! error response).
//! `unload` sends the child a `shutdown` request so plugin `unload()` hooks
//! can still use the filesystem and game queries, waits for the reply, then
//! closes the parent's socket end and reaps the child.
//!
//! *** VERIFY BEFORE USE ***
//! The IServerPluginCallbacks method list below follows the Valve
//! Developer Wiki (https://developer.valvesoftware.com/wiki/IServerPluginCallbacks)
//! and the historical public/engine/iserverplugin.h header. The first
//! nine methods (Load through LevelShutdown) and `ClientCommand` have been
//! implemented for real. The other client/command callbacks added in later
//! interface versions (ClientActive through ClientConnect,
//! NetworkIDValidated, OnQueryCvarValueFinished, OnEdictAllocated/Freed,
//! ...) are backed by `generic_stub`, a placeholder that safely ignores
//! whatever arguments it's called with and returns 0 (== false ==
//! PLUGIN_CONTINUE == null, a safe default for all of them).
//!
//! This padding exists so that if your exact TF2 build's interface has a
//! few more trailing methods than the nine implemented here, the engine
//! calling into one of them lands on a harmless no-op instead of jumping
//! into unmapped memory. It is NOT a substitute for implementing the
//! callbacks you actually want to act on - look up their real position
//! in your hl2sdk-tf2 checkout (public/engine/iserverplugin.h) and
//! replace the matching stub slot. `stub_count` is a guess at "more than
//! enough"; too large is harmless (an unindexed stub is simply never
//! called), but too *small* for your build's real interface means a call
//! past the end of the array - a crash. When in doubt, raise it.
//!
//! `plugin_interface_versions` - the versions of *our own*
//! IServerPluginCallbacks *we* claim to implement - is a separate concern
//! from engine-side detection: a wrong entry there just means
//! CreateInterface returns null for it and the engine tries the next one
//! (or logs an error and moves on) - it can't crash anything the way a
//! wrong engine-side vtable index can, so it doesn't need the same
//! verified-match treatment, even though it now comes from the codegen
//! too (consistency, not safety).
//!
//! Build with `cargo build --release`: the result is
//! target/release/libzorcerer.so. Cargo adds the `lib` prefix, so install it
//! without the prefix at `<mod>/addons/<name>.so` alongside a matching .vdf,
//! e.g. `tf/addons/zorcerer.so` + `tf/addons/zorcerer.vdf`. For fast iteration
//! without restarting the server, the engine also supports
//! loading/unloading a VSP interactively from the server console:
//! `plugin_load addons/zorcerer` / `plugin_unload <index>` (index shown
//! by `plugin_print`) - no .vdf needed while testing. Note `plugin_load`
//! only works before a map is running (see the console-command discussion
//! earlier) - the .vdf route is what actually loads this on a live server.

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::os::fd::RawFd;
use std::ptr;

use serde::Serialize;

use crate::codegen::indexes;
use crate::core::engine_clients;
use crate::core::engine_commands;
use crate::core::engine_filesystem;
use crate::core::plugin::plugin_manager::{self, Manager};
use crate::io::log::log_line;
use crate::ipc::event::Event;
use crate::ipc::fork_process::{self, ForkedChild};
use crate::ipc::identifier_registry::Identifiers;
use crate::ipc::json_rpc::{self, ClientPrintHandler, CommandHandler, FileHandler, QueryHandler};
use crate::ipc::query_types::game_queries;
use crate::ipc::shutdown;
use crate::ssdk::types::{CCommand, PluginResult};
use crate::ssdk::{self, *};
use crate::ssdk::vsp::*;

/// Process-global storage for the engine-side state below.
///
/// The engine invokes VSP callbacks from one thread at a time, and the handler
/// tables hand `json_listener` raw pointers into these cells, so the state is
/// shared the same way the module-level variables are in the Zig original.
struct Global<T>(UnsafeCell<T>);

// SAFETY: every access happens from the engine's VSP callback thread (or the
// forked child's single thread); see `send_manager_event`.
unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    const fn as_ptr(&self) -> *mut T {
        self.0.get()
    }

    /// Borrows the cell's value mutably.
    ///
    /// # Safety
    ///
    /// Callers keep the returned reference short-lived and never hold two
    /// references to the same cell at once, including across a call that
    /// reaches the cell through a handler table.
    #[allow(clippy::mut_from_ref)]
    unsafe fn get(&self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

/// VSP callbacks this entrypoint implements. `vsp::VTable` owns the slot
/// order; this instance only selects the concrete functions.
static PLUGIN_VTABLE: vsp::VTable = vsp::VTable {
    load: load,
    unload: unload,
    pause: pause,
    unpause: unpause,
    getPluginDescription: get_plugin_description,
    levelInit: level_init,
    serverActivate: server_activate,
    levelShutdown: level_shutdown,
    clientCommand: client_command,
    ..default()
};

/// Engine-side state for the read-only game queries served to the plugin
/// manager. Filled in `load()` and cleared in `unload()`.
static GAME_QUERIES: Global<game_queries::Queries> = Global::new(game_queries::Queries::new());

/// Callback table `json_listener` uses to answer child game queries.
fn game_query_handler() -> QueryHandler {
    QueryHandler {
        context: GAME_QUERIES.as_ptr().cast(),
        handle: game_queries::Queries::handle,
    }
}

/// Engine-side `game://` filesystem service. Bound in `load()` and released
/// in `unload()`; the plugin-manager child reaches it only over IPC.
static ENGINE_FILESYSTEM: Global<engine_filesystem::Binding> =
    Global::new(engine_filesystem::Binding::new());

/// Callback table `json_listener` uses to answer child filesystem
/// requests.
fn engine_file_handler() -> FileHandler {
    FileHandler {
        context: ENGINE_FILESYSTEM.as_ptr().cast(),
        handle: engine_filesystem::Binding::handle,
    }
}

/// Engine-side command executor. Bound in `load()` and cleared in `unload()`;
/// the plugin-manager child reaches it only over IPC.
static ENGINE_COMMANDS: Global<engine_commands::Binding> =
    Global::new(engine_commands::Binding::new());

/// Callback table `json_listener` uses to execute child command
/// requests.
fn engine_command_handler() -> CommandHandler {
    CommandHandler {
        context: ENGINE_COMMANDS.as_ptr().cast(),
        handle: engine_commands::Binding::handle,
    }
}

/// Engine-side client-console printer. Bound in `load()` and cleared in
/// `unload()`; the plugin-manager child reaches it only over IPC while a
/// `ClientCommand` callback is active.
static ENGINE_CLIENTS: Global<engine_clients::Binding> =
    Global::new(engine_clients::Binding::new());

/// Callback table `json_listener` uses to print messages to clients.
fn engine_client_print_handler() -> ClientPrintHandler {
    ClientPrintHandler {
        context: ENGINE_CLIENTS.as_ptr().cast(),
        handle: engine_clients::Binding::handle,
    }
}

/// Plugin manager singleton. The forked child (`plugin_manager_child`) uses it to
/// discover/cache the plugin .so files under tf/addons/zorcerer/plugins/, run
/// each plugin's load() hook, and serve callback events through
/// `plugin_manager::listen_for_events`. The parent only wires the engine logger into its
/// copy before forking and keeps the manifests from `read_config()`; the child's
/// own copy is released when it exits
/// (see src/core/plugin/PluginManager.zig).
static PLUGIN_MANAGER: Global<Manager> = Global::new(Manager::new());

/// The forked plugin-manager process, or `None` while none runs.
static MANAGER_CHILD: Global<Option<ForkedChild>> = Global::new(None);

/// Child body: loads the plugin manager, then serves callback events until the
/// parent closes the channel.
///
/// A failed load is logged to the parent over the IPC channel, and the child
/// still serves events so the parent's synchronous exchanges never block on a
/// process that has stopped reading. The parent does not wait for a readiness
/// notification: `load` returns once the child has been forked.
///
/// Loading allocates and performs file and dynamic-library I/O in the child.
/// That is safe only as long as the parent is effectively single-threaded when
/// `fork_child` is called, which holds for the engine's VSP `Load` call.
fn plugin_manager_child(fd: RawFd) {
    // The child must not call the engine's inherited LogPrint after the fork;
    // route manager and plugin messages to the parent over IPC instead.
    unsafe { PLUGIN_MANAGER.get() }.set_ipc_logger(fd);

    if let Err(err) = unsafe { PLUGIN_MANAGER.get() }.load_plugins() {
        log_line!("[Zorcerer] Plugin load failed: {:?}\n", err);
        plugin_manager::listen_for_events(fd);
        unsafe { PLUGIN_MANAGER.get() }.unload_all();
        return;
    }

    plugin_manager::listen_for_events(fd);
    unsafe { PLUGIN_MANAGER.get() }.unload_all();
}

/// Copies `text` and a terminating NUL into `buffer`, like
/// `std.fmt.bufPrintZ(buffer, "{s}", .{text})`.
///
/// Returns the copied bytes without the NUL (the pointer of the returned slice
/// is a valid C string), or `None` when the text and the NUL do not fit.
fn buf_print_z<'a>(buffer: &'a mut [u8], text: &str) -> Option<&'a [u8]> {
    let bytes = text.as_bytes();
    if bytes.len() + 1 > buffer.len() {
        return None;
    }
    buffer[..bytes.len()].copy_from_slice(bytes);
    buffer[bytes.len()] = 0;
    Some(&buffer[..bytes.len()])
}

/// Binds the engine filesystem used to serve `game://` requests from the
/// plugin manager.
///
/// The full `IFileSystem` interface answers `VFileSystem022`; its
/// `IBaseFileSystem` half is requested separately when the engine exposes it
/// as a top-level interface, and `Binding::bind` falls back to the
/// `QueryInterface` slot or the secondary subobject otherwise. A missing or
/// incompatible filesystem is logged but not fatal: `plugin://` access keeps
/// working and `game://` requests then report `file_unavailable`.
///
/// Side effects: replaces the process-global binding's interface pointers,
/// resolved virtuals, and handle tables.
fn bind_engine_filesystem(interface_factory: CreateInterfaceFn) {
    let mut filesystem_version_buffer = [0u8; 64];
    let Some(filesystem_version) = buf_print_z(
        &mut filesystem_version_buffer,
        indexes::FILESYSTEM_INTERFACE_VERSION,
    ) else {
        log_line!("[Zorcerer] Engine filesystem version string is too long\n");
        return;
    };
    // SAFETY: the version is NUL-terminated and the factory accepts a null
    // return-code pointer.
    let filesystem =
        unsafe { interface_factory(filesystem_version.as_ptr().cast(), ptr::null_mut()) };

    let mut base_version_buffer = [0u8; 64];
    let base_version = buf_print_z(
        &mut base_version_buffer,
        indexes::BASEFILESYSTEM_INTERFACE_VERSION,
    );
    let base = match base_version {
        // SAFETY: as above.
        Some(version) => unsafe { interface_factory(version.as_ptr().cast(), ptr::null_mut()) },
        None => ptr::null_mut(),
    };

    if let Err(err) = unsafe { ENGINE_FILESYSTEM.get() }.bind(filesystem, base) {
        log_line!("[Zorcerer] game:// filesystem unavailable: {:?}\n", err);
        return;
    }
    log_line!("[Zorcerer] game:// filesystem bound\n");
}

unsafe extern "C" fn load(
    _this: *mut c_void,
    interface_factory: CreateInterfaceFn,
    _game_server_factory: CreateInterfaceFn,
) -> bool {
    // Probe the engine interface before binding anything else. The generated
    // slot indexes are only trustworthy for the exact build they came from;
    // `vsp_host` records both the answered version and whether it matches.
    let Some(probe) = vsp_host::probe_engine(interface_factory) else {
        return false;
    };
    if !probe.supported {
        log_line!(
            "[Zorcerer] engine version mismatch: indices are for {}, engine answered as {} - refusing to install hooks\n",
            indexes::INTERFACEVERSION_VENGINESERVER,
            probe.version
        );
        return false;
    }

    log_line!(
        "[Zorcerer] Load() reached, engine version confirmed: {}\n",
        probe.version
    );
    let Some(engine) = vsp_host::engine_interface() else {
        return false;
    };

    // Game queries and command execution run here, in the engine process.
    // Resolve the cvar interface now, while the engine's factory is still
    // available; the pointer itself stays valid for the whole process
    // lifetime.
    unsafe { GAME_QUERIES.get() }.set_engine(engine);
    unsafe { ENGINE_COMMANDS.get() }.bind(engine);
    unsafe { ENGINE_CLIENTS.get() }.bind(engine);
    let mut cvar_version_buffer = [0u8; 32];
    let cvar_version = buf_print_z(&mut cvar_version_buffer, indexes::CVAR_INTERFACE_VERSION);
    let cvar = match cvar_version {
        // SAFETY: the version is NUL-terminated and the factory accepts a
        // null return-code pointer.
        Some(version_z) => unsafe { interface_factory(version_z.as_ptr().cast(), ptr::null_mut()) },
        None => ptr::null_mut(),
    };
    unsafe { GAME_QUERIES.get() }.set_cvar(cvar);

    if unsafe { MANAGER_CHILD.get() }.is_some() {
        log_line!("[Zorcerer] plugin manager is already running; refusing a second one\n");
        return false;
    }

    // Bind before the fork so the child's first `game://` request always has
    // a handler in this process.
    bind_engine_filesystem(interface_factory);

    match fork_process::fork_child(plugin_manager_child) {
        Ok(child) => unsafe { *MANAGER_CHILD.get() = Some(child) },
        Err(err) => {
            log_line!("[Zorcerer] forking the plugin manager failed: {:?}\n", err);
            return false;
        }
    }

    // The child loads plugins in its own process and then serves events until
    // unload() closes the socket and reaps it. Log lines the child sends during
    // loading stay buffered until the first event exchange forwards them.

    let manifests = unsafe { PLUGIN_MANAGER.get() }.read_config().ok();
    if let Some(m) = manifests {
        for manifest in m {
            eprint!("\n{}: {}\n", manifest.id, manifest.version);
        }
    }

    true
}

unsafe extern "C" fn unload(_this: *mut c_void) {
    log_line!("[Zorcerer] unloading, removing demo hooks.\n");

    if let Some(child) = unsafe { MANAGER_CHILD.get() }.as_mut() {
        // The shutdown request lets the child run unload() while the channel
        // and the engine filesystem are still usable. If it cannot be sent,
        // finish() still closes the socket, which makes the child exit.
        if let Err(err) = shutdown::send(child.socket) {
            log_line!(
                "[Zorcerer] sending shutdown to the plugin manager failed: {:?}\n",
                err
            );
        }
        if let Err(err) = json_rpc::json_listener(
            child.socket,
            Identifiers::ShutdownRequestId as _,
            game_query_handler(),
            engine_file_handler(),
            engine_command_handler(),
            engine_client_print_handler(),
        ) {
            log_line!(
                "[Zorcerer] plugin manager shutdown exchange failed: {:?}\n",
                err
            );
        }
        if let Err(err) = child.finish() {
            log_line!("[Zorcerer] plugin manager shutdown failed: {:?}\n", err);
        }
        unsafe { *MANAGER_CHILD.get() = None };
    }

    unsafe { ENGINE_FILESYSTEM.get() }.deinit();

    // Releases the manifests the parent parsed in load(). The child's plugin
    // state lived in its own copy of the manager and is already gone.
    unsafe { PLUGIN_MANAGER.get() }.deinit();
    unsafe { GAME_QUERIES.get() }.clear();
    unsafe { ENGINE_COMMANDS.get() }.clear();
    unsafe { ENGINE_CLIENTS.get() }.clear();
    vsp_host::clear();
    // The log module keeps the captured sink: the engine interface stays
    // resident for the whole process lifetime, so it remains valid, and
    // plugin_load/reload re-captures it in load() anyway.
}

/// Reports one VSP callback to the forked plugin manager and executes its
/// reply.
///
/// Does nothing while no manager process is running (before `load` succeeds or
/// after `unload`). The exchange is synchronous: the manager answers every
/// event with exactly one response frame, which `json_listener` prints, so
/// the acknowledgement reaches stderr before the callback returns. Log notifications
/// sent by the child meanwhile are forwarded instead of being mistaken for the
/// response.
///
/// `payload` is optional JSON text with event parameters; the manager forwards
/// it unchanged to Lua scripts and native plugins.
///
/// The engine invokes VSP callbacks from one thread at a time; this function
/// is not reentrant and must not be called concurrently.
///
/// Errors are logged rather than propagated: the engine callbacks have no way
/// to report failure, and `unload` owns the manager's lifetime.
fn send_manager_event(event: Event, payload: Option<&[u8]>) {
    let Some(child) = unsafe { MANAGER_CHILD.get() }.as_mut() else {
        return;
    };

    if let Err(err) = event.send(child.socket, payload) {
        log_line!(
            "[Zorcerer] sending the {} event to the plugin manager failed: {:?}\n",
            event.as_str(),
            err
        );
        return;
    }

    if let Err(err) = json_rpc::json_listener(
        child.socket,
        Identifiers::EventRequestId as _,
        game_query_handler(),
        engine_file_handler(),
        engine_command_handler(),
        engine_client_print_handler(),
    ) {
        log_line!(
            "[Zorcerer] handling the plugin manager's reply to {} failed: {:?}\n",
            event.as_str(),
            err
        );
    }
}

/// VSP `Pause` callback: notifies the manager that the game was paused.
unsafe extern "C" fn pause(_this: *mut c_void) {
    send_manager_event(Event::Pause, None);
}

/// VSP `UnPause` callback: notifies the manager that the game was unpaused.
unsafe extern "C" fn unpause(_this: *mut c_void) {
    send_manager_event(Event::Unpause, None);
}

/// VSP `GetPluginDescription` callback: returns the text the engine shows in
/// `plugin_print`. The returned string is static and needs no release.
unsafe extern "C" fn get_plugin_description(_this: *mut c_void) -> *const c_char {
    c"Zorcerer".as_ptr()
}

/// VSP `LevelInit` callback: logs the map and notifies the manager.
/// `map_name` is the engine-owned, zero-terminated map name; it is only read
/// during this call. The manager receives it in the event payload as JSON.
unsafe extern "C" fn level_init(_this: *mut c_void, map_name: *const c_char) {
    // SAFETY: the engine passes a valid, zero-terminated map name that stays
    // alive for the duration of this call.
    let name = unsafe { CStr::from_ptr(map_name) }.to_bytes();
    let display_name = String::from_utf8_lossy(name);
    log_line!("[Zorcerer] LevelInit: {}\n", display_name);
    unsafe { GAME_QUERIES.get() }.set_map(name);

    #[derive(Serialize)]
    struct Payload<'a> {
        map: &'a str,
    }
    let payload = serde_json::to_string(&Payload { map: &display_name }).ok();
    send_manager_event(Event::LevelInit, payload.as_deref().map(str::as_bytes));
}

/// VSP `ServerActivate` callback: logs the edict and client limits and
/// notifies the manager. `edict_list` is deliberately ignored because the
/// manager receives no engine memory across the process boundary.
unsafe extern "C" fn server_activate(
    _this: *mut c_void,
    _edict_list: *mut c_void,
    edict_count: c_int,
    client_max: c_int,
) {
    log_line!(
        "[Zorcerer] ServerActivate: {} edicts, {} max clients\n",
        edict_count,
        client_max
    );

    #[derive(Serialize)]
    struct Payload {
        edict_count: c_int,
        client_max: c_int,
    }
    let payload = serde_json::to_string(&Payload {
        edict_count,
        client_max,
    })
    .ok();
    send_manager_event(Event::ServerActivate, payload.as_deref().map(str::as_bytes));
}

/// VSP `LevelShutdown` callback: logs the shutdown and notifies the manager.
unsafe extern "C" fn level_shutdown(_this: *mut c_void) {
    log_line!("[Zorcerer] LevelShutdown\n");
    unsafe { GAME_QUERIES.get() }.clear_map();
    send_manager_event(Event::LevelShutdown, None);
}

/// VSP `ClientCommand` callback: forwards a player's console command to the
/// plugin manager and replies to the client if a script printed something.
///
/// `entity` is the issuing player's edict and `args` is the engine's
/// `CCommand`; both are borrowed for the duration of this call. The command
/// text is copied into the event payload before the callback returns, so no
/// engine pointer crosses the process boundary.
///
/// While the manager handles the event, `zostd.client_print()` can reach this
/// process through `engine.client_print` and is printed to `entity`. Returning
/// `PLUGIN_STOP` when that happened keeps the game DLL from processing the
/// same command and printing an unknown-command message.
unsafe extern "C" fn client_command(
    _this: *mut c_void,
    entity: *mut c_void,
    args: *const CCommand,
) -> c_int {
    // SAFETY: the engine passes its live `CCommand`, borrowed for this call.
    let args = unsafe { &*args };
    let Some(command) = args.command_text() else {
        return PluginResult::Continue as c_int;
    };

    unsafe { ENGINE_CLIENTS.get() }.begin_command(entity);
    send_manager_event(Event::ClientCommand, Some(command));
    if unsafe { ENGINE_CLIENTS.get() }.end_command() {
        PluginResult::Stop as c_int
    } else {
        PluginResult::Continue as c_int
    }
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateInterface(
    name: *const c_char,
    return_code: *mut c_int,
) -> *mut c_void {
    // SAFETY: the engine passes a zero-terminated interface name.
    unsafe { vsp_host::create_interface(&PLUGIN_VTABLE, name, return_code) }
}