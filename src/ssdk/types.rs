use std::{ffi::{c_char, c_int, c_void}, mem::offset_of};

/// Result values of `PLUGIN_RESULT`, the C enum returned by callbacks such as
/// `ClientCommand`.
///
/// The SDK declares the enum with an `int` representation, so the Entrypoint
/// uses `c_int` for the callback return type and these constants for the
/// values. Returning `plugin_stop` from `ClientCommand` keeps the game DLL from
/// processing the command again.
#[repr(C)]
pub enum PluginResult {
    Continue,
    /// Run the game DLL function but use this plugin's return value instead.
    Override,
    /// Do not run the game DLL function at all.
    Stop
}

#[repr(C)]
pub enum IFace {
    /// `CreateInterface` success code returned through its optional out-parameter.
    Ok,
    /// `CreateInterface` failure code returned through its optional out-parameter.
    Failed
}

/// Binary layout of Source's `CCommand` (see `tier1/convar.h`).
///
/// The engine passes a reference to its own `CCommand` into `ClientCommand`.
/// This mirror exists only to read the tokenized command text without calling
/// C++ methods through the reference. The field names match the SDK's private
/// members to make the layout easy to audit; they are not a public API.
///
/// Invariants: `m_nArgc` is the number of parsed arguments, `m_nArgv0Size` is
/// the byte length of argument zero, and `m_pArgSBuffer` holds the full
/// NUL-terminated command line. `m_ppArgv` points into the two buffers and is
/// not used here. `command_text()` only reads the first `m_nArgc > 0` case.
#[repr(C)]
pub struct CCommand {
    /// Number of tokenized arguments, including the command name.
    pub m_nArgc: c_int,
    /// Size of the command name in `m_pArgSBuffer`.
    pub m_nArgv0Size: c_int,
    /// Full command line, NUL-terminated by the engine.
    pub m_pArgSBuffer: [u8; 512],
    /// Tokenized argument storage; unused by this mirror.
    pub m_pArgvBuffer: [u8; 512],
    /// Pointers into `m_pArgvBuffer`; unused by this mirror.
    pub m_ppArgv: [*const u8; 64],
}

impl CCommand {
    /// Returns the full command line, excluding the terminating NUL.
    ///
    /// Returns `None` when the engine reported no arguments. The returned
    /// slice borrows the engine-owned `CCommand` and is valid only during
    /// the `ClientCommand` callback.
    ///
    /// (Zig: `std.mem.sliceTo(self.m_pArgSBuffer[0..], 0)` - up to the
    /// first NUL, or the whole buffer when no NUL is present.)
    pub fn command_text(&self) -> Option<&[u8]> {
        if self.m_nArgc <= 0 {
            return None;
        }
        let end = self
            .m_pArgSBuffer
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.m_pArgSBuffer.len());
        let text = &self.m_pArgSBuffer[..end];
        if text.is_empty() {
            return None;
        }
        Some(text)
    }
}

/// The public fields of `ConCommandBase` (convar.h:99-175 [checkout]).
///
/// Only the layout is mirrored; the virtual methods are never called through
/// this struct.
#[repr(C)]
pub struct ConCommandBase {
    /// Primary vtable pointer.
    pub vtable: *const c_void,
    /// `m_pNext`.
    pub next: *mut ConCommandBase,
    /// `m_bRegistered`.
    pub registered: bool,
    /// Padding before the pointer-aligned name.
    pub padding0: [u8; 7],
    /// `m_pszName`.
    pub name: *const c_char,
    /// `m_pszHelpString`.
    pub help: *const c_char,
    /// `m_nFlags`.
    pub flags: c_int,
    /// Padding to the 8-byte alignment of the `IConVar` base.
    pub padding1: [u8; 4],
}
 
const _: () = {
    assert!(
        offset_of!(ConCommandBase, name) == 24,
        "ConCommandBase.m_pszName moved"
    );
    assert!(
        offset_of!(ConCommandBase, flags) == 40,
        "ConCommandBase.m_nFlags moved"
    );
};

/// The `ConVar` data layout needed to read a value (convar.h:318-452
/// [checkout]).
///
/// `ConVar` inherits `ConCommandBase` (primary base) and `IConVar` (secondary
/// base with its own vtable pointer). The value accessors are inline in C++
/// and read `m_pParent->m_pszString`/`m_fValue`/`m_nValue`, so the same fields
/// are mirrored here. A found cvar's `parent` is the root declaration; when it
/// is null the found object itself is used, matching the engine's invariant
/// that a registered cvar's parent is itself.
#[repr(C)]
pub struct ConVar {
    /// `ConCommandBase` primary base.
    pub base: ConCommandBase,
    /// `IConVar` secondary vtable pointer.
    pub iconvar_vtable: *const c_void,
    /// `m_pParent`.
    pub parent: *mut ConVar,
    /// `m_pszDefaultValue`.
    pub default_value: *const c_char,
    /// `m_pszString`.
    pub string_value: *const c_char,
    /// `m_StringLength`.
    pub string_length: c_int,
    /// `m_fValue`.
    pub float_value: f32,
    /// `m_nValue`.
    pub int_value: c_int,
    /// `m_bHasMin`.
    pub has_min: bool,
    /// Padding before `m_fMinVal`.
    pub padding0: [u8; 3],
    /// `m_fMinVal`.
    pub min_value: f32,
    /// `m_bHasMax`.
    pub has_max: bool,
    /// Padding before `m_fMaxVal`.
    pub padding1: [u8; 3],
    /// `m_fMaxVal`.
    pub max_value: f32,
    /// Padding before `m_fnChangeCallback`.
    pub padding2: [u8; 4],
    /// `m_fnChangeCallback`.
    pub change_callback: *const c_void,
    /// `m_bHasCompMin`.
    pub has_comp_min: bool,
    /// Padding before `m_fCompMinVal`.
    pub padding3: [u8; 3],
    /// `m_fCompMinVal`.
    pub comp_min_value: f32,
    /// `m_bHasCompMax`.
    pub has_comp_max: bool,
    /// Padding before `m_fCompMaxVal`.
    pub padding4: [u8; 3],
    /// `m_fCompMaxVal`.
    pub comp_max_value: f32,
    /// `m_bCompetitiveRestrictions`.
    pub competitive_restrictions: bool,
    /// Trailing padding to the struct's 8-byte alignment.
    pub padding5: [u8; 7],
}
 
const _: () = {
    assert!(offset_of!(ConVar, parent) == 56, "ConVar.m_pParent moved");
    assert!(offset_of!(ConVar, string_value) == 72, "ConVar.m_pszString moved");
    assert!(offset_of!(ConVar, float_value) == 84, "ConVar.m_fValue moved");
    assert!(offset_of!(ConVar, int_value) == 88, "ConVar.m_nValue moved");
};

/// `MAX_PLAYER_NAME_LENGTH` (const.h:41 [checkout]).
pub const MAX_PLAYER_NAME_LEN: usize = 32;
 
/// `SIGNED_GUID_LEN + 1` (const.h:74 [checkout]): 32 hashed characters plus
/// the terminator.
pub const MAX_GUID_LEN: usize = 33;
 
/// `MAX_CUSTOM_FILES` (const.h:99 [checkout]).
pub const MAX_CUSTOM_FILES: usize = 4;
 
/// The subset of `player_info_t` (cdll_int.h:71-96 [checkout]) this module
/// reads. The struct keeps the full layout, including `customFiles` and
/// `filesDownloaded`, because the engine writes the complete C++ object.
///
/// `REPLAY_ENABLED` adds `isreplay` after `ishltv`; the following fields stay
/// aligned either way, so this layout is valid for both configurations.
#[repr(C)]
pub struct PlayerInfo {
    /// `name[MAX_PLAYER_NAME_LENGTH]`.
    pub name: [u8; MAX_PLAYER_NAME_LEN],
    /// `userID`.
    pub user_id: c_int,
    /// `guid[SIGNED_GUID_LEN + 1]`.
    pub guid: [u8; MAX_GUID_LEN],
    /// Padding before the 4-byte-aligned `friendsID`.
    pub padding0: [u8; 3],
    /// `friendsID`.
    pub friends_id: u32,
    /// `friendsName[MAX_PLAYER_NAME_LENGTH]`.
    pub friends_name: [u8; MAX_PLAYER_NAME_LEN],
    /// `fakeplayer`.
    pub fake_player: bool,
    /// `ishltv`.
    pub is_hltv: bool,
    /// `isreplay` when `REPLAY_ENABLED` is set; otherwise padding.
    pub is_replay: bool,
    /// Padding before the 4-byte-aligned `customFiles`.
    pub padding1: u8,
    /// `customFiles[MAX_CUSTOM_FILES]`.
    pub custom_files: [u32; MAX_CUSTOM_FILES],
    /// `filesDownloaded`.
    pub files_downloaded: u8,
    /// Trailing padding to the struct's 4-byte alignment.
    pub padding2: [u8; 3],
}
 
// These offsets are the Itanium C++ ABI layout of the declarations in
// cdll_int.h [checkout]. Keeping them explicit makes an accidental field
// reorder a compile error rather than a silent misread.
const _: () = {
    assert!(offset_of!(PlayerInfo, user_id) == 32, "player_info_t.userID moved");
    assert!(offset_of!(PlayerInfo, guid) == 36, "player_info_t.guid moved");
    assert!(offset_of!(PlayerInfo, friends_id) == 72, "player_info_t.friendsID moved");
    assert!(offset_of!(PlayerInfo, friends_name) == 76, "player_info_t.friendsName moved");
    assert!(offset_of!(PlayerInfo, fake_player) == 108, "player_info_t.fakeplayer moved");
    assert!(offset_of!(PlayerInfo, custom_files) == 112, "player_info_t.customFiles moved");
};