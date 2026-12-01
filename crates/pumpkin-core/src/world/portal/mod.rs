use std::sync::Arc;

use pumpkin_data::Block;
use pumpkin_data::block_properties::HorizontalAxis;
use pumpkin_data::dimension::Dimension;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use super::World;

pub mod end;
pub mod nether;
pub mod poi;

pub use nether::{NetherPortal, PortalSearchResult};
pub use poi::PortalPoiStorage;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PortalType {
    Nether,
    End,
}

impl PortalType {
    pub fn get_portal_transition_time(
        &self,
        current_world: &World,
        entity: &dyn crate::entity::EntityBase,
    ) -> u32 {
        match self {
            Self::End => 0,
            Self::Nether => entity.get_player().map_or(0, |player| {
                let invulnerable = player
                    .abilities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .invulnerable;
                let level_info = current_world.level_info.load();
                let delay = if invulnerable {
                    level_info.game_rules.players_nether_portal_creative_delay
                } else {
                    level_info.game_rules.players_nether_portal_default_delay
                };
                delay.clamp(0, i64::from(u32::MAX)) as u32
            }),
        }
    }

    #[expect(clippy::too_many_lines)]
    pub async fn get_portal_destination(
        &self,
        current_level: &World,
        dest_world: Arc<World>,
        caller: &dyn crate::entity::EntityBase,
        entry_pos: BlockPos,
    ) -> Option<TeleportTransition> {
        match self {
            Self::End => {
                let is_end_portal = dest_world.dimension == Dimension::THE_END
                    || current_level.dimension == Dimension::THE_END;

                if is_end_portal {
                    if dest_world.dimension == Dimension::THE_END {
                        // Entering the End: spawn on the obsidian platform at (100, 49, 0) for players, or (100, 50, 0) for other entities
                        let is_player = caller
                            .get_living_entity()
                            .is_some_and(crate::entity::living::LivingEntity::is_player);
                        let y = if is_player { 49.0 } else { 50.0 };

                        let platform_pos = BlockPos::new(100, 49, 0);

                        // Ensure chunks covering the platform are loaded/generated
                        let center_chunk =
                            Vector2::new(platform_pos.0.x >> 4, platform_pos.0.z >> 4);
                        dest_world
                            .level
                            .get_or_fetch_chunk(center_chunk, |_| ())
                            .await;

                        // Generate/regenerate the obsidian platform (5x5 obsidian at Y=48, and 5x5x3 air above it)
                        for dx in -2..=2 {
                            for dz in -2..=2 {
                                for dy in -1..3 {
                                    let block = if dy == -1 {
                                        Block::OBSIDIAN
                                    } else {
                                        Block::AIR
                                    };
                                    let target_pos = BlockPos::new(
                                        platform_pos.0.x + dx,
                                        platform_pos.0.y + dy,
                                        platform_pos.0.z + dz,
                                    );
                                    dest_world.set_block_state(
                                        &target_pos,
                                        block.default_state.id,
                                        BlockFlags::NOTIFY_ALL,
                                    );
                                }
                            }
                        }

                        Some(TeleportTransition {
                            new_world: dest_world,
                            position: Vector3::new(100.5f64, y, 0.5f64),
                            yaw: Some(90.0f32),
                            pitch: None,
                        })
                    } else {
                        // Leaving the End through the exit portal: return to overworld spawn
                        if let Some(player) =
                            current_level.get_player_by_id(caller.get_entity().entity_id)
                        {
                            match player.client.as_ref() {
                                crate::net::ClientPlatform::Java(client) => {
                                    if let Ok(data) = client.serialize_packet(&pumpkin_protocol::java::client::play::CGameEvent::new(
                                        pumpkin_protocol::java::client::play::GameEvent::WinGame,
                                        1.0,
                                    )) {
                                        client.try_enqueue_packet(data);
                                    }
                                }
                                crate::net::ClientPlatform::Bedrock(client) => {
                                    if let Ok(data) = client.serialize_packet(
                                        &pumpkin_protocol::bedrock::client::CShowCredits {
                                            player_runtime_id: (caller.get_entity().entity_id
                                                as u64)
                                                .into(),
                                            credits_state: 0.into(),
                                        },
                                    ) {
                                        client.try_enqueue_packet(data);
                                    }
                                }
                                crate::net::ClientPlatform::SimulatedPlayer(_) => {},
                            }
                        }

                        let info = dest_world.level_info.load();
                        Some(TeleportTransition {
                            new_world: dest_world,
                            position: Vector3::new(
                                f64::from(info.spawn_x) + 0.5,
                                f64::from(info.spawn_y),
                                f64::from(info.spawn_z) + 0.5,
                            ),
                            yaw: None,
                            pitch: None,
                        })
                    }
                } else {
                    None
                }
            }
            Self::Nether => {
                let pos = caller.get_entity().pos.load();
                let current_yaw = caller.get_entity().yaw.load();
                let dimensions = caller.get_entity().entity_dimension.load();
                let scale_factor_new = dest_world.dimension.coordinate_scale;
                let scale_factor_current = current_level.dimension.coordinate_scale;

                let teleportation_scale = scale_factor_current / scale_factor_new;
                let (clamped_x, clamped_z) = {
                    let worldborder = dest_world
                        .worldborder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    worldborder.clamp_block(
                        (pos.x * teleportation_scale).floor() as i32,
                        (pos.z * teleportation_scale).floor() as i32,
                    )
                };

                let approximate_exit_pos =
                    BlockPos::new(clamped_x, pos.y.floor() as i32, clamped_z);
                let to_nether = dest_world.dimension == Dimension::THE_NETHER;

                let exit_portal = if let Some(portal_pos) =
                    NetherPortal::search_for_portal(&dest_world, approximate_exit_pos, to_nether)
                        .await
                {
                    let axis = NetherPortal::axis_at(&dest_world, &portal_pos)
                        .unwrap_or(HorizontalAxis::X);
                    PortalSearchResult::largest_around(&dest_world, portal_pos, axis)
                } else {
                    if caller.is_spectator() {
                        return None;
                    }

                    let source_portal_axis = NetherPortal::axis_at(current_level, &entry_pos)
                        .unwrap_or(HorizontalAxis::X);
                    let reach = nether::PORTAL_CREATE_BLOCK_REACH;
                    let (x, z) = (approximate_exit_pos.0.x, approximate_exit_pos.0.z);
                    for chunk_x in (x - reach) >> 4..=(x + reach) >> 4 {
                        for chunk_z in (z - reach) >> 4..=(z + reach) >> 4 {
                            dest_world
                                .level
                                .get_or_fetch_chunk(Vector2::new(chunk_x, chunk_z), |_| ())
                                .await;
                        }
                    }

                    let Some((build_pos, is_fallback)) = NetherPortal::find_safe_location(
                        &dest_world,
                        approximate_exit_pos,
                        source_portal_axis,
                    ) else {
                        tracing::error!(
                            "Unable to create a portal, likely target out of worldborder"
                        );
                        return None;
                    };
                    NetherPortal::build_portal_frame(
                        &dest_world,
                        build_pos,
                        source_portal_axis,
                        is_fallback,
                    );
                    PortalSearchResult {
                        lower_corner: build_pos,
                        axis: source_portal_axis,
                        width: 2,
                        height: 3,
                    }
                };

                let (portal_axis, relative_offset) =
                    NetherPortal::axis_at(current_level, &entry_pos).map_or_else(
                        || (HorizontalAxis::X, Vector3::new(0.5, 0.0, 0.0)),
                        |axis| {
                            let entry_portal =
                                PortalSearchResult::largest_around(current_level, entry_pos, axis);
                            (axis, entry_portal.entity_pos_in_portal(pos, &dimensions))
                        },
                    );

                let target_pos = exit_portal.calculate_exit_position(relative_offset, &dimensions);
                let position = PortalSearchResult::find_collision_free_position(
                    &dest_world,
                    target_pos,
                    caller,
                    &dimensions,
                );
                let yaw = exit_portal.calculate_teleport_yaw(current_yaw, Some(portal_axis));

                Some(TeleportTransition {
                    new_world: dest_world,
                    position,
                    yaw: Some(yaw),
                    pitch: None,
                })
            }
        }
    }
}

pub struct TeleportTransition {
    pub new_world: Arc<World>,
    pub position: Vector3<f64>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
}

pub struct PortalProcessor {
    pub portal_type: PortalType,
    pub entry_position: BlockPos,
    pub portal_time: u32,
    pub inside_portal_this_tick: bool,
    pub destination_world: Arc<World>,
}

impl PortalProcessor {
    pub const fn new(
        portal_type: PortalType,
        entry_position: BlockPos,
        destination_world: Arc<World>,
    ) -> Self {
        Self {
            portal_type,
            entry_position,
            portal_time: 0,
            inside_portal_this_tick: true,
            destination_world,
        }
    }

    pub fn process_portal_teleportation(
        &mut self,
        current_world: &World,
        entity: &dyn crate::entity::EntityBase,
        allowed_to_teleport: bool,
    ) -> bool {
        if !self.inside_portal_this_tick {
            self.decay_tick();
            return false;
        }

        self.inside_portal_this_tick = false;
        if !allowed_to_teleport {
            return false;
        }

        let portal_time = self.portal_time;
        self.portal_time += 1;
        portal_time
            >= self
                .portal_type
                .get_portal_transition_time(current_world, entity)
    }

    pub const fn decay_tick(&mut self) {
        self.portal_time = self.portal_time.saturating_sub(4);
    }

    #[must_use]
    pub const fn has_expired(&self) -> bool {
        self.portal_time == 0
    }
}
