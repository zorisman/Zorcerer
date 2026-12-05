//! Read-only game-state queries executed in the engine process.
//!
//! The plugin-manager child never dereferences an engine pointer. When a
//! native plugin or Lua script asks for game state, the child sends an
//! `Query.QueryRequest` to this process, and `Queries.handle` answers through
//! the typed `IVEngineServer` and `ICvar` bindings below. All access is
//! synchronous and read-only.
//!
//! The engine interface and the cvar interface are process-lifetime objects.
//! `Queries` only stores the already-resolved interface pointers and the map
//! name cached from the VSP `levelInit` callback; it never holds a pointer
//! into engine memory that outlives one query.

const std = @import("std");
const zroot = @import("zroot");
const ipc = zroot.ipc;
const Query = ipc.Query.Query;
const QueryError = ipc.Query.Query.QueryError;
const QueryResult = ipc.QueryResult;
const ssdk = zroot.ssdk;
const EngineAbi = ssdk.EngineAbi;
const CvarAbi = ssdk.CvarAbi;
const cvar_never_as_string = ssdk.cvar_never_as_string;
const PlayerInfo = ssdk.PlayerInfo;
const ConVar = ssdk.ConVar;

/// Longest text value returned by a query. Matches `MAX_PATH`, the bound the
/// engine documents for `GetGameDir`.
pub const max_text_len: usize = 260;

/// The engine-facing side of game queries.
///
/// One instance lives in the engine process and is filled by `Entrypoint` as
/// the interfaces and map name become available. `context` handed to the
/// JSON-RPC listener is a pointer to this value, so it must not move while the
/// listener is running (the Entrypoint keeps it in a global).
pub const Queries = struct {
    /// Bound `IVEngineServer`, or null before `load()`.
    engine: ?*anyopaque = null,
    /// Bound `ICvar`, or null when the interface could not be resolved.
    cvar: ?*anyopaque = null,
    /// Current map name copied from `levelInit`. Only the first
    /// `max_text_len` bytes are kept.
    map_name: [max_text_len]u8 = undefined,
    /// Number of valid bytes in `map_name`; zero outside a level.
    map_name_len: usize = 0,

    /// Forgets the engine bindings. Called from the VSP `unload` callback.
    pub fn clear(self: *Queries) void {
        self.engine = null;
        self.cvar = null;
        self.map_name_len = 0;
    }

    /// Records the engine interface used for all non-cvar queries.
    pub fn setEngine(self: *Queries, engine: ?*anyopaque) void {
        self.engine = engine;
    }

    /// Records the cvar interface used for server-cvar queries.
    pub fn setCvar(self: *Queries, cvar: ?*anyopaque) void {
        self.cvar = cvar;
    }

    /// Caches the current map name. Overlong names are stored truncated.
    pub fn setMap(self: *Queries, name: []const u8) void {
        const stored = @min(name.len, self.map_name.len);
        @memcpy(self.map_name[0..stored], name[0..stored]);
        self.map_name_len = stored;
    }

    /// Clears the cached map name when the level shuts down.
    pub fn clearMap(self: *Queries) void {
        self.map_name_len = 0;
    }

    /// Returns the cached map name, or an empty slice outside a level.
    ///
    /// Public because the `QueryResult` builders read it from the engine-side
    /// instance while assembling the `server_info` result.
    pub fn mapName(self: *const Queries) []const u8 {
        return self.map_name[0..self.map_name_len];
    }

    /// Executes one query and returns its JSON result text.
    ///
    /// The returned slice is owned by the caller and allocated with
    /// `allocator`.
    ///
    /// Errors: `QueryError` when the required interface is unavailable, plus
    /// allocation and serialization errors from the result builders.
    pub fn handle(
        context: ?*anyopaque,
        allocator: std.mem.Allocator,
        request: Query.QueryRequest,
    ) anyerror![]u8 {
        const self: *Queries = @ptrCast(@alignCast(context orelse return QueryError.EngineUnavailable));
        return switch (request.query) {
            .server_info => QueryResult.ServerInfo.build(self, allocator),
            .player_info => QueryResult.PlayerInfo.build(self, allocator, request.index),
            .entity_exists => QueryResult.EntityInfo.build(self, allocator, request.index),
            .server_cvar => QueryResult.CvarValue.buildServerCvar(self, allocator, request.name),
            .client_cvar => QueryResult.CvarValue.buildClientCvar(self, allocator, request.index, request.name),
        };
    }
};
