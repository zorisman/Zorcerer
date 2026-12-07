//! SDK-style names (`m_nArgc`, `levelInit`, `getPluginDescription`, ...) are
//! kept deliberately, as in the original, so the layout stays easy to
//! audit against the Source SDK headers - hence the file-wide
//! `non_snake_case` allow.
#![allow(non_snake_case)]

pub mod vsp;
pub mod types;