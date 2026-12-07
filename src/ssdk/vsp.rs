use crate::{codegen::indexes as Indexes, ssdk::types::CCommand};
use core::ffi::{c_char, c_int, c_void};

/// Typed description of the `IServerPluginCallbacks` methods the Entrypoint
/// implements. Field order is the Source vtable slot order;
/// `into_source_vtable` turns one into the flat pointer array the engine
/// consumes.
///
/// Every callback receives the plugin instance pointer as `this`; the
/// Entrypoint ignores it because its state is process-global.
#[repr(C)]
pub struct VTable {
    /// Slot 0: called once by the engine to let the plugin initialize.
    /// Returning false tells the engine the plugin refused to load.
    pub load: unsafe extern "C" fn(
        this: *mut c_void,
        interface_factory: CreateInterfaceFn,
        game_server_factory: CreateInterfaceFn,
    ) -> bool,

    pub unload: unsafe extern "C" fn(this: *mut c_void),

    pub pause: unsafe extern "C" fn(this: *mut c_void),

    pub unpause: unsafe extern "C" fn(this: *mut c_void),

    pub getPluginDescription: unsafe extern "C" fn(this: *mut c_void) -> *const c_char,

    pub levelInit: unsafe extern "C" fn(this: *mut c_void, map_name: *const c_char),

    pub serverActivate: unsafe extern "C" fn(
        this: *mut c_void,
        edict_list: *mut c_void,
        edict_count: c_int,
        client_max: c_int,
    ),

    pub gameFrame: unsafe extern "C" fn(this: *mut c_void, simulating: bool),

    pub levelShutdown: unsafe extern "C" fn(this: *mut c_void),

    pub clientActive: unsafe extern "C" fn(this: *mut c_void, entity: *mut c_void),

    pub clientDisconnect: unsafe extern "C" fn(this: *mut c_void, entity: *mut c_void),

    pub clientPutInServer:
        unsafe extern "C" fn(this: *mut c_void, entity: *mut c_void, player_name: *const c_char),

    pub setCommandClient: unsafe extern "C" fn(this: *mut c_void, index: c_int),

    pub clientSettingsChanged: unsafe extern "C" fn(this: *mut c_void, entity: *mut c_void),

    pub clientConnect: unsafe extern "C" fn(
        this: *mut c_void,
        allow_connect: *mut bool,
        entity: *mut c_void,
        name: *const c_char,
        address: *const c_char,
        reject: *mut u8,
        max_reject_len: c_int,
    ) -> c_int,

    /// Slot 15: a client typed a command at its console.
    ///
    /// `entity` is the issuing player's `edict_t*` and `args` is the engine's
    /// `CCommand&`, both borrowed for the duration of the call. Return
    /// `PLUGIN_STOP` to keep the game DLL from also processing the command.
    pub clientCommand: unsafe extern "C" fn(
        this: *mut c_void,
        entity: *mut c_void,
        args: *const CCommand,
    ) -> c_int,
}

impl VTable {
    /// Number of leading slots described by named fields, in vtable order.
    pub const IMPLEMENTED_COUNT: usize = 16;

    /// Total number of slots in a generated vtable, including the padding
    /// that makes it safe for interface versions newer than the implemented
    /// methods.
    pub const SLOT_COUNT: usize = Self::IMPLEMENTED_COUNT + STUB_COUNT;

    /// Zig: every field except `load` and `unload` carries a default
    /// initializer (`= VspDefaults.pause`, ...), so the struct literal
    /// `.{ .load = .., .unload = .. }` is complete. Rust has no field
    /// defaults, so this constructor plays that role and fills the other
    /// fourteen fields from `VspDefaults`; override a slot afterwards by
    /// assigning the field.
    pub fn new(
        load: unsafe extern "C" fn(
            this: *mut c_void,
            interface_factory: CreateInterfaceFn,
            game_server_factory: CreateInterfaceFn,
        ) -> bool,
        unload: unsafe extern "C" fn(this: *mut c_void),
    ) -> Self {
        Self {
            load,
            unload,
            pause: VspDefaults::pause,
            unpause: VspDefaults::unpause,
            getPluginDescription: VspDefaults::getPluginDescription,
            levelInit: VspDefaults::levelInit,
            serverActivate: VspDefaults::serverActivate,
            gameFrame: VspDefaults::gameFrame,
            levelShutdown: VspDefaults::levelShutdown,
            clientActive: VspDefaults::clientActive,
            clientDisconnect: VspDefaults::clientDisconnect,
            clientPutInServer: VspDefaults::clientPutInServer,
            setCommandClient: VspDefaults::setCommandClient,
            clientSettingsChanged: VspDefaults::clientSettingsChanged,
            clientConnect: VspDefaults::clientConnect,
            clientCommand: VspDefaults::clientCommand,
        }
    }

    /// Converts this description into the flat slot array the engine reads
    /// through the plugin instance's vptr.
    ///
    /// The returned array is a value, not a view into `self`, so it stays
    /// independent of the `VTable` and of this call's stack frame. The caller
    /// must store it somewhere with a stable address (for example a global)
    /// before publishing a pointer to it to the engine.
    ///
    /// (Zig: `var source: [slot_count]Slot = undefined;` - every slot is
    /// written below, so the null-initialized array only replaces the
    /// `undefined`; `Slot` is nullable in Rust by itself, as in Zig's `?*const anyopaque`.)
    pub fn into_source_vtable(&self) -> [Slot; Self::SLOT_COUNT] {
        let mut source: [Slot; Self::SLOT_COUNT] = [core::ptr::null(); Self::SLOT_COUNT];
        source[0] = self.load as usize as Slot;
        source[1] = self.unload as usize as Slot;
        source[2] = self.pause as usize as Slot;
        source[3] = self.unpause as usize as Slot;
        source[4] = self.getPluginDescription as usize as Slot;
        source[5] = self.levelInit as usize as Slot;
        source[6] = self.serverActivate as usize as Slot;
        source[7] = self.gameFrame as usize as Slot;
        source[8] = self.levelShutdown as usize as Slot;
        source[9] = self.clientActive as usize as Slot;
        source[10] = self.clientDisconnect as usize as Slot;
        source[11] = self.clientPutInServer as usize as Slot;
        source[12] = self.setCommandClient as usize as Slot;
        source[13] = self.clientSettingsChanged as usize as Slot;
        source[14] = self.clientConnect as usize as Slot;
        source[15] = self.clientCommand as usize as Slot;

        for slot in &mut source[Self::IMPLEMENTED_COUNT..] {
            *slot = generic_stub as usize as Slot;
        }
        source
    }
}

impl Default for VTable {
    fn default() -> Self {
        return VTable {
            load: VspDefaults::load,
            unload: VspDefaults::unload,
            pause: VspDefaults::pause,
            unpause: VspDefaults::unpause,
            getPluginDescription: VspDefaults::getPluginDescription,
            levelInit: VspDefaults::levelInit,
            serverActivate: VspDefaults::serverActivate,
            gameFrame: VspDefaults::gameFrame,
            levelShutdown: VspDefaults::levelShutdown,
            clientActive: VspDefaults::clientActive,
            clientDisconnect: VspDefaults::clientDisconnect,
            clientPutInServer: VspDefaults::clientPutInServer,
            setCommandClient: VspDefaults::setCommandClient,
            clientSettingsChanged: VspDefaults::clientSettingsChanged,
            clientConnect: VspDefaults::clientConnect,
            clientCommand: VspDefaults::clientCommand,
        };
    }
}

/// Version strings this plugin answers to, newest first. All of them get
/// the same vtable - the padding described above is what makes that safe.
///
/// Expected from `crate::codegen::indexes` (Zig values in
/// engine_indexes.zig:26-28): `INTERFACEVERSION_ISERVERPLUGINCALLBACKS` =
/// "ISERVERPLUGINCALLBACKS003", `_VERSION_2` = "ISERVERPLUGINCALLBACKS002",
/// `_VERSION_1` = "ISERVERPLUGINCALLBACKS001".
pub const PLUGIN_INTERFACE_VERSIONS: [&str; 3] = [
    Indexes::INTERFACEVERSION_ISERVERPLUGINCALLBACKS,
    Indexes::INTERFACEVERSION_ISERVERPLUGINCALLBACKS_VERSION_2,
    Indexes::INTERFACEVERSION_ISERVERPLUGINCALLBACKS_VERSION_1,
];

/// IVEngineServer interface version strings the engine module might
/// answer with, newest first. Both these strings and the LogPrint slot
/// index that logPrintOf() consumes come from the same codegen module,
/// so engine probing and index use agree on which engine build the slot
/// layout was recorded for. Order: the current build answers with the
/// exact string the codegen generated for, while older recognized builds
/// surface only through the fallback constants.
pub const ENGINE_INTERFACE_VERSIONS: [&str; 3] = [
    Indexes::INTERFACEVERSION_VENGINESERVER,
    Indexes::INTERFACEVERSION_VENGINESERVER_VERSION_22,
    Indexes::INTERFACEVERSION_VENGINESERVER_VERSION_21,
];

// Zig: `pub const Slot = ?*const anyopaque;` - a nullable opaque pointer.
// Rust raw pointers are nullable by themselves, which is the direct mapping.
pub type Slot = *const c_void;
// Zig: `?*c_int` out-parameter and `?*anyopaque` return are nullable raw pointers.
pub type CreateInterfaceFn =
    unsafe extern "C" fn(name: *const c_char, return_code: *mut c_int) -> *mut c_void;

mod VspDefaults {
    use super::*;
    use crate::ssdk::types::{CCommand, PluginResult};

    pub unsafe extern "C" fn load(
        this: *mut c_void,
        interface_factory: CreateInterfaceFn,
        game_server_factory: CreateInterfaceFn,
    ) -> bool {
        let _ = this;
        let _ = interface_factory;
        let _ = game_server_factory;

        false
    }

    pub unsafe extern "C" fn unload(this: *mut c_void) {
        let _ = this;
    }

    pub unsafe extern "C" fn pause(this: *mut c_void) {
        let _ = this;
    }

    pub unsafe extern "C" fn unpause(this: *mut c_void) {
        let _ = this;
    }

    pub unsafe extern "C" fn getPluginDescription(this: *mut c_void) -> *const c_char {
        let _ = this;
        c"Unnamed plugin".as_ptr()
    }

    pub unsafe extern "C" fn levelInit(this: *mut c_void, map_name: *const c_char) {
        let _ = this;
        let _ = map_name;
    }

    pub unsafe extern "C" fn serverActivate(
        this: *mut c_void,
        edict_list: *mut c_void,
        edict_count: c_int,
        client_max: c_int,
    ) {
        let _ = this;
        let _ = edict_list;
        let _ = edict_count;
        let _ = client_max;
    }

    pub unsafe extern "C" fn gameFrame(this: *mut c_void, simulating: bool) {
        let _ = this;
        let _ = simulating;
    }

    pub unsafe extern "C" fn levelShutdown(this: *mut c_void) {
        let _ = this;
    }

    pub unsafe extern "C" fn clientActive(this: *mut c_void, entity: *mut c_void) {
        let _ = this;
        let _ = entity;
    }

    pub unsafe extern "C" fn clientDisconnect(this: *mut c_void, entity: *mut c_void) {
        let _ = this;
        let _ = entity;
    }

    pub unsafe extern "C" fn clientPutInServer(
        this: *mut c_void,
        entity: *mut c_void,
        player_name: *const c_char,
    ) {
        let _ = this;
        let _ = entity;
        let _ = player_name;
    }

    pub unsafe extern "C" fn setCommandClient(this: *mut c_void, index: c_int) {
        let _ = this;
        let _ = index;
    }

    pub unsafe extern "C" fn clientSettingsChanged(this: *mut c_void, entity: *mut c_void) {
        let _ = this;
        let _ = entity;
    }

    pub unsafe extern "C" fn clientConnect(
        this: *mut c_void,
        allow_connect: *mut bool,
        entity: *mut c_void,
        name: *const c_char,
        address: *const c_char,
        reject: *mut u8,
        max_reject_len: c_int,
    ) -> c_int {
        let _ = this;
        let _ = allow_connect;
        let _ = entity;
        let _ = name;
        let _ = address;
        let _ = reject;
        let _ = max_reject_len;
        PluginResult::Continue as c_int
    }

    pub unsafe extern "C" fn clientCommand(
        this: *mut c_void,
        entity: *mut c_void,
        args: *const CCommand,
    ) -> c_int {
        let _ = this;
        let _ = entity;
        let _ = args;
        PluginResult::Continue as c_int
    }
}

/// Placeholder for every method this foundation doesn't implement yet.
/// Declared with zero parameters on purpose: the calling convention
/// doesn't validate argument count on entry, so this safely ignores
/// whatever registers/stack the real call set up and returns 0 in the
/// return register - false / PLUGIN_CONTINUE / null, whichever the real
/// signature expected. Replace the corresponding slot below once you
/// actually need that callback to do something.
unsafe extern "C" fn generic_stub() -> usize {
    0
}

/// "More than enough" trailing slots for interface versions newer than
/// what's implemented above. Raise this if your SDK header has more
/// methods than this accounts for; see the module doc-comment.
const STUB_COUNT: usize = 20;

#[cfg(test)]
mod tests {
    use crate::ssdk::types::CCommand;

    #[test]
    fn ccommand_matches_the_source_sdk_binary_layout() {
        assert_eq!(1544, core::mem::size_of::<CCommand>());
        assert_eq!(0, core::mem::offset_of!(CCommand, m_nArgc));
        assert_eq!(4, core::mem::offset_of!(CCommand, m_nArgv0Size));
        assert_eq!(8, core::mem::offset_of!(CCommand, m_pArgSBuffer));
        assert_eq!(520, core::mem::offset_of!(CCommand, m_pArgvBuffer));
        assert_eq!(1032, core::mem::offset_of!(CCommand, m_ppArgv));
    }

    #[test]
    fn ccommand_command_text_reads_the_nul_terminated_command_line() {
        let mut command: CCommand = unsafe { core::mem::zeroed() };
        command.m_nArgc = 2;
        let text = b"zlua ping";
        command.m_pArgSBuffer[..text.len()].copy_from_slice(text);

        assert_eq!(text.as_slice(), command.command_text().unwrap());

        command.m_nArgc = 0;
        assert!(command.command_text().is_none());
    }
}
