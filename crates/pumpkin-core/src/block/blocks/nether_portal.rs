use std::sync::{Arc, atomic::Ordering};

use pumpkin_data::{
    Block, BlockState, BlockStateId, Rotation,
    block_properties::{Axis, HorizontalAxis, NetherPortalLikeProperties},
    dimension::Dimension,
    entity::EntityType,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::{
    Difficulty,
    math::{vector2::Vector2, vector3::Vector3, wrap_degrees},
};
use rand::RngExt;
use uuid::Uuid;

use crate::{
    block::{
        BlockBehaviour, GetStateForNeighborUpdateArgs, OnEntityCollisionArgs, OnStateReplacedArgs,
        RandomTickArgs,
    },
    entity::{
        mob::spawn::{EntitySpawnReason, finalize_spawn},
        r#type::from_type,
    },
    world::{
        natural_spawner::{any_player_close_enough_for_spawning, is_valid_spawn_floor},
        portal::{PortalType, nether::NetherPortal},
    },
};

#[pumpkin_block("minecraft:nether_portal")]
pub struct NetherPortalBlock;

impl BlockBehaviour for NetherPortalBlock {
    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let direction_axis = args.direction.to_axis();
        let state_axis = NetherPortalLikeProperties::from_state_id(args.state_id).axis;
        let state_axis_full: Axis = match state_axis {
            HorizontalAxis::X => Axis::X,
            HorizontalAxis::Z => Axis::Z,
        };
        let wrong_axis = args.direction.is_horizontal() && direction_axis != state_axis_full;
        if wrong_axis
            || Block::from_state_id(args.neighbor_state_id) == &Block::NETHER_PORTAL
            || NetherPortal::get_on_axis(args.world, args.position, state_axis)
                .is_some_and(|portal| portal.was_already_valid())
        {
            return args.state_id;
        }
        Block::AIR.default_state.id
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        let world = args.world;
        let difficulty = world.level_info.load().difficulty;
        if !world.is_spawning_monsters()
            || difficulty == Difficulty::Peaceful
            || !world.dimension.nether_portal_spawns_piglin
            || rand::rng().random_range(0..2000) >= difficulty as u32
            || !any_player_close_enough_for_spawning(
                world,
                Vector2::new(args.position.0.x >> 4, args.position.0.z >> 4),
            )
        {
            return;
        }

        let mut pos = *args.position;
        while world.get_block(&pos) == &Block::NETHER_PORTAL {
            pos = pos.down();
        }

        if !is_valid_spawn_floor(world.get_block_state(&pos), &EntityType::ZOMBIFIED_PIGLIN) {
            return;
        }

        let spawn_pos = Vector3::new(
            f64::from(pos.0.x) + 0.5,
            f64::from(pos.0.y + 1),
            f64::from(pos.0.z) + 0.5,
        );
        let mob = from_type(
            &EntityType::ZOMBIFIED_PIGLIN,
            spawn_pos,
            world,
            Uuid::new_v4(),
        );
        let yaw = wrap_degrees(rand::rng().random::<f32>() * 360.0);
        mob.get_entity().set_rotation(yaw, 0.0);
        mob.get_entity().body_yaw.store(yaw);
        finalize_spawn(&mob, world, EntitySpawnReason::Structure, None);
        if !world.spawn_entity(mob.clone()) {
            return;
        }
        if let Some(mob) = mob.get_mob() {
            mob.play_ambient_sound();
        }

        mob.get_entity()
            .portal_cooldown
            .store(mob.get_dimension_changing_delay(), Ordering::Relaxed);
        if let Some(vehicle) = mob.get_entity().get_vehicle() {
            vehicle
                .get_entity()
                .portal_cooldown
                .store(vehicle.get_dimension_changing_delay(), Ordering::Relaxed);
        }
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        let target_world =
            if args.world.dimension.minecraft_name == Dimension::THE_NETHER.minecraft_name {
                args.server.get_world_from_dimension(&Dimension::OVERWORLD)
            } else {
                args.server.get_world_from_dimension(&Dimension::THE_NETHER)
            };

        if Arc::ptr_eq(&target_world, args.world) {
            return;
        }

        tracing::debug!(
            "Nether portal collision at {:?}, targeting world {:?}",
            args.position,
            target_world.dimension.minecraft_name
        );
        args.entity.get_entity().try_use_portal(
            args.entity,
            PortalType::Nether,
            target_world,
            *args.position,
        );
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        // Remove from POI storage when portal block is replaced
        let mut poi_storage = args
            .world
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        poi_storage.remove(args.position);
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        match rotation {
            Rotation::Clockwise90 | Rotation::CounterClockwise90 => {
                let mut props = NetherPortalLikeProperties::from_state_id(state_id);
                props.axis = match props.axis {
                    HorizontalAxis::X => HorizontalAxis::Z,
                    HorizontalAxis::Z => HorizontalAxis::X,
                };
                let new_state_id = props.to_state_id(block);
                BlockState::from_id(new_state_id)
            }
            _ => BlockState::from_id(state_id),
        }
    }
}
