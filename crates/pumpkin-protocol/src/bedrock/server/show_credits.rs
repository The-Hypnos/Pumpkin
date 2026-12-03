use crate::{
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::PacketRead,
};
use pumpkin_macros::packet;

#[derive(PacketRead)]
#[packet(75)]
pub struct SShowCredits {
    pub player_runtime_id: VarULong,
    pub credits_state: VarInt,
}
