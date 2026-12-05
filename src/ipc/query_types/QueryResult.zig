const std = @import("std");
const zroot = @import("zroot");
const GameQueriesModule = @import("GameQueries.zig");
const GameQueries = GameQueriesModule.Queries;
const ipc = zroot.ipc;
const Query = ipc.Query.Query;
const QueryError = ipc.Query.Query.QueryError;
const QueryResult = ipc.QueryResult;
const ssdk = zroot.ssdk;
const EngineAbi = ssdk.EngineAbi;
const CvarAbi = ssdk.CvarAbi;
const cvar_never_as_string = ssdk.cvar_never_as_string;
const SsdkPlayerInfo = ssdk.PlayerInfo;
const ConVar = ssdk.ConVar;

/// JSON result of the cvar queries.
pub const CvarValue = struct {
    /// Nonzero when the cvar was found.
    found: bool,
    /// Integer representation of the value.
    int_value: c_int,
    /// Floating-point representation of the value.
    float_value: f32,
    /// String representation of the value.
    text: []const u8,

    /// Builds the `server_cvar` result.
    pub fn buildServerCvar(queries: *GameQueries, allocator: std.mem.Allocator, name: []const u8) ![]u8 {
        const cvar = queries.cvar orelse return QueryError.CvarUnavailable;
        const abi = CvarAbi.bind(cvar);

        const name_z = try allocator.dupeZ(u8, name);
        defer allocator.free(name_z);

        const found = abi.find_var(cvar, name_z) orelse {
            return std.json.Stringify.valueAlloc(allocator, QueryResult.CvarValue{
                .found = false,
                .int_value = 0,
                .float_value = 0,
                .text = "",
            }, .{});
        };

        return std.json.Stringify.valueAlloc(allocator, buildCvarValueGetter(found), .{});
    }

    /// Builds the `client_cvar` result.
    pub fn buildClientCvar(
        queries: *GameQueries,
        allocator: std.mem.Allocator,
        index: c_int,
        name: []const u8,
    ) ![]u8 {
        const engine = queries.engine orelse return QueryError.EngineUnavailable;
        const abi = EngineAbi.bind(engine);

        const name_z = try allocator.dupeZ(u8, name);
        defer allocator.free(name_z);

        const value = abi.get_client_con_var_value(engine, index, name_z) orelse {
            return std.json.Stringify.valueAlloc(allocator, QueryResult.CvarValue{
                .found = false,
                .int_value = 0,
                .float_value = 0,
                .text = "",
            }, .{});
        };

        return std.json.Stringify.valueAlloc(allocator, QueryResult.CvarValue{
            .found = true,
            .int_value = 0,
            .float_value = 0,
            .text = std.mem.span(value),
        }, .{});
    }

    /// Builds the JSON value for a found server cvar.
    ///
    /// The C++ accessors read the root declaration through `m_pParent`; this
    /// mirrors that behavior, including the `FCVAR_NEVER_AS_STRING` check.
    pub fn buildCvarValueGetter(found: *const ConVar) QueryResult.CvarValue {
        const root = found.parent orelse found;

        const text = if ((found.base.flags & cvar_never_as_string) != 0)
            "FCVAR_NEVER_AS_STRING"
        else if (root.string_value) |string_value|
            std.mem.span(string_value)
        else
            "";

        return .{
            .found = true,
            .int_value = root.int_value,
            .float_value = root.float_value,
            .text = text,
        };
    }
};

/// JSON result of the `server_info` query.
pub const ServerInfo = struct {
    /// Nonzero when the engine is a dedicated server.
    dedicated: bool,
    /// Nonzero when the server is paused.
    paused: bool,
    /// Number of entity slots the engine reports in use.
    entity_count: c_int,
    /// Engine build number.
    server_version: c_int,
    /// Seconds since server start.
    server_time: f32,
    /// Game/mod directory, for example `tf`.
    game_dir: []const u8,
    /// Current map name, or an empty string outside a level.
    map_name: []const u8,

    /// Builds the `server_info` result.
    pub fn build(queries: *GameQueries, allocator: std.mem.Allocator) ![]u8 {
        const engine = queries.engine orelse return QueryError.EngineUnavailable;
        const abi = EngineAbi.bind(engine);

        var game_dir: [GameQueriesModule.max_text_len]u8 = undefined;
        @memset(&game_dir, 0);
        abi.get_game_dir(engine, &game_dir, game_dir.len);
        const game_dir_len = std.mem.indexOfScalar(u8, &game_dir, 0) orelse game_dir.len;

        return std.json.Stringify.valueAlloc(allocator, QueryResult.ServerInfo{
            .dedicated = abi.is_dedicated_server(engine),
            .paused = abi.is_paused(engine),
            .entity_count = abi.get_entity_count(engine),
            .server_version = abi.get_server_version(engine),
            .server_time = abi.get_server_time(engine),
            .game_dir = game_dir[0..game_dir_len],
            .map_name = queries.mapName(),
        }, .{});
    }
};

/// JSON result of the `player_info` query.
pub const PlayerInfo = struct {
    /// Nonzero when the engine returned info for the requested slot.
    present: bool,
    /// Entity index the caller requested.
    index: c_int,
    /// Server-assigned user id.
    user_id: c_int,
    /// Steam friends id.
    friends_id: u32,
    /// Player display name.
    name: []const u8,
    /// Steam id string.
    guid: []const u8,
    /// Steam friends name.
    friends_name: []const u8,
    /// Nonzero when the client is a bot.
    fake_player: bool,
    /// Nonzero when the client is an HLTV proxy.
    is_hltv: bool,

    /// Builds the `player_info` result.
    pub fn build(queries: *GameQueries, allocator: std.mem.Allocator, index: c_int) ![]u8 {
        const engine = queries.engine orelse return QueryError.EngineUnavailable;
        const abi = EngineAbi.bind(engine);

        var info: SsdkPlayerInfo = std.mem.zeroes(SsdkPlayerInfo);
        const present = abi.get_player_info(engine, index, &info);
        if (!present) {
            return std.json.Stringify.valueAlloc(allocator, QueryResult.PlayerInfo{
                .present = false,
                .index = index,
                .user_id = 0,
                .friends_id = 0,
                .name = "",
                .guid = "",
                .friends_name = "",
                .fake_player = false,
                .is_hltv = false,
            }, .{});
        }

        return std.json.Stringify.valueAlloc(allocator, QueryResult.PlayerInfo{
            .present = true,
            .index = index,
            .user_id = info.user_id,
            .friends_id = info.friends_id,
            .name = textField(&info.name),
            .guid = textField(&info.guid),
            .friends_name = textField(&info.friends_name),
            .fake_player = info.fake_player,
            .is_hltv = info.is_hltv,
        }, .{});
    }
};

/// JSON result of the `entity_exists` query.
pub const EntityInfo = struct {
    /// Nonzero when the engine has an entity at the requested index.
    exists: bool,

    /// Builds the `entity_exists` result.
    pub fn build(queries: *GameQueries, allocator: std.mem.Allocator, index: c_int) ![]u8 {
        const engine = queries.engine orelse return QueryError.EngineUnavailable;
        const abi = EngineAbi.bind(engine);
        return std.json.Stringify.valueAlloc(allocator, QueryResult.EntityInfo{
            .exists = abi.p_entity_of_ent_index(engine, index) != null,
        }, .{});
    }
};

/// Reads one fixed-size, possibly unterminated player-info field.
///
/// Returns `field` up to its first zero byte, or the whole field when it has no
/// terminator.
fn textField(field: []const u8) []const u8 {
    return std.mem.sliceTo(field, 0);
}
