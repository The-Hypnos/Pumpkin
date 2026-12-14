use crate::entity::projectile::owner::ProjectileOwner;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::entity::item::ItemEntity;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::projectile::{
    ProjectileHit, get_hit_result_on_move_vector, hit_target_or_deflect_self, update_rotation,
};
use crate::world::World;
use crate::world::loot::{LootContextParameters, LootTableHandle, generate_loot_from_handle};
use crate::{
    entity::{Entity, EntityBase, living::LivingEntity, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::Block;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::particle::Particle;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
use pumpkin_data::tag;
use pumpkin_data::tag::Taggable;
use pumpkin_data::tracked_data::fishing_bobber;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::math;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::legacy_rand::LegacyRand;
use pumpkin_util::random::{RandomImpl, get_seed};
use pumpkin_world::clip::ClipBlock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FishHookState {
    Flying,
    HookedInEntity,
    Bobbing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenWaterType {
    AboveWater,
    InsideWater,
    Invalid,
}

pub struct FishingBobberEntity {
    pub entity: Entity,
    pub owner: ProjectileOwner,
    hooked_entity_id: AtomicI32,
    state: AtomicCell<FishHookState>,
    biting: AtomicBool,
    open_water: AtomicBool,
    out_of_water_time: AtomicI32,
    life: AtomicI32,
    nibble: AtomicI32,
    time_until_lured: AtomicI32,
    time_until_hooked: AtomicI32,
    fish_angle: AtomicCell<f32>,
    random: Mutex<LegacyRand>,
    synced_random: Mutex<LegacyRand>,
    luck: i32,
    lure_speed: i32,
}

impl FishingBobberEntity {
    const MAX_OUT_OF_WATER_TIME: i32 = 10;
    const MAX_GROUND_LIFE: i32 = 1200;
    const MAX_OWNER_DISTANCE_SQUARED: f64 = 1024.0;
    const INERTIA: f64 = 0.92;
    const GRAVITY: f64 = 0.03;

    pub fn new_with_rod(entity: Entity, owner: &Player, lure_speed: i32, luck: i32) -> Self {
        let mut owner_pos = owner.living_entity.entity.pos.load();
        owner_pos.y += owner.living_entity.entity.get_eye_height() - 0.1;
        entity.set_pos(owner_pos);
        entity
            .data
            .store(owner.living_entity.entity.entity_id, Ordering::Relaxed);

        Self {
            entity,
            owner: ProjectileOwner::new(Some(&owner.living_entity.entity)),
            hooked_entity_id: AtomicI32::new(0),
            state: AtomicCell::new(FishHookState::Flying),
            biting: AtomicBool::new(false),
            open_water: AtomicBool::new(true),
            out_of_water_time: AtomicI32::new(0),
            life: AtomicI32::new(0),
            nibble: AtomicI32::new(0),
            time_until_lured: AtomicI32::new(0),
            time_until_hooked: AtomicI32::new(0),
            fish_angle: AtomicCell::new(0.0),
            random: Mutex::new(LegacyRand::from_seed(get_seed())),
            synced_random: Mutex::new(LegacyRand::from_seed(0)),
            luck: luck.max(0),
            lure_speed: lure_speed.max(0),
        }
    }

    fn draw<T>(&self, draw: impl FnOnce(&mut LegacyRand) -> T) -> T {
        draw(&mut self.random.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn draw_synced<T>(&self, draw: impl FnOnce(&mut LegacyRand) -> T) -> T {
        draw(
            &mut self
                .synced_random
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    pub fn launch(&self, player: &Player, yaw: f32, pitch: f32) {
        let player_pos = player.position();
        let y_angle = -yaw.to_radians() - std::f32::consts::PI;
        let x_angle = -pitch.to_radians();
        let y_cos = math::cos(y_angle);
        let y_sin = math::sin(y_angle);
        let x_cos = -math::cos(x_angle);
        let x_sin = math::sin(x_angle);
        self.entity.set_pos(Vector3::new(
            player_pos.x - f64::from(y_sin) * 0.3,
            player.eye_position().y,
            player_pos.z - f64::from(y_cos) * 0.3,
        ));

        let direction = Vector3::new(
            f64::from(-y_sin),
            f64::from((-(x_sin / x_cos)).clamp(-5.0, 5.0)),
            f64::from(-y_cos),
        );
        let scale = 0.6 / direction.length();
        let velocity = self.draw(|random| {
            direction.multiply(
                scale + random.next_triangular(0.5, 0.010_336_5),
                scale + random.next_triangular(0.5, 0.010_336_5),
                scale + random.next_triangular(0.5, 0.010_336_5),
            )
        });
        self.entity.velocity.store(velocity);
        self.entity.set_rotation(
            velocity.x.atan2(velocity.z).to_degrees() as f32,
            velocity.y.atan2(velocity.x.hypot(velocity.z)).to_degrees() as f32,
        );
    }

    #[must_use]
    pub fn is_open_water_fishing(&self) -> bool {
        self.open_water.load(Ordering::Relaxed)
    }

    fn discard(&self, owner: Option<&Player>) {
        if let Some(owner) = owner {
            let _ = owner.fishing_bobber.compare_exchange(
                self.entity.entity_id,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        self.entity.remove();
    }

    fn should_stop_fishing(&self, owner: &Player) -> bool {
        let owner_entity = owner.get_entity();
        if owner_entity.is_alive()
            && !owner.is_spectator()
            && owner.living_entity.health.load() > 0.0
            && (owner.inventory.held_item().item == &Item::FISHING_ROD
                || owner.inventory.off_hand_item().item == &Item::FISHING_ROD)
            && self
                .entity
                .pos
                .load()
                .squared_distance_to_vec(&owner_entity.pos.load())
                <= Self::MAX_OWNER_DISTANCE_SQUARED
        {
            return false;
        }

        self.discard(Some(owner));
        true
    }

    fn set_hooked(&self, hooked: Option<&Entity>) {
        self.hooked_entity_id.store(
            hooked.map_or(0, |hooked| hooked.entity_id),
            Ordering::Relaxed,
        );
        self.entity.set_synced_data(
            fishing_bobber::HOOKED_ENTITY,
            hooked.map_or(0, |hooked| hooked.entity_id + 1),
        );
    }

    fn set_biting(&self, biting: bool) {
        self.biting.store(biting, Ordering::Relaxed);
        self.entity
            .set_synced_data(fishing_bobber::DATA_BITING, biting);
        if biting {
            let mut velocity = self.entity.velocity.load();
            velocity.y =
                -0.4 * f64::from(self.draw_synced(|random| random.next_inbetween_f32(0.6, 1.0)));
            self.entity.velocity.store(velocity);
        }
    }

    fn is_water(world: &World, pos: &BlockPos) -> bool {
        world.get_fluid(pos).has_tag(&tag::Fluid::MINECRAFT_WATER)
    }

    fn is_source_water(world: &World, pos: &BlockPos) -> bool {
        let (fluid, state) = world.get_fluid_and_fluid_state(pos);
        fluid.has_tag(&tag::Fluid::MINECRAFT_WATER) && state.is_source
    }

    fn water_height(world: &World, pos: &BlockPos) -> f32 {
        if !Self::is_water(world, pos) {
            return 0.0;
        }
        if Self::is_water(world, &pos.up()) {
            return 1.0;
        }
        world.get_fluid_and_fluid_state(pos).1.height
    }

    pub fn reel_in(&self, player: &Player, rod: &ItemStack) -> i32 {
        if self.should_stop_fishing(player) {
            return 0;
        }

        let world = self.entity.world.load();
        let hooked_id = self.hooked_entity_id.load(Ordering::Relaxed);
        let mut dmg = 0;

        if hooked_id != 0
            && let Some(hooked) = world.get_entity_by_id(hooked_id)
        {
            self.pull_entity(player, hooked.as_ref());
            if let Some(item) = hooked.cast_any().downcast_ref::<ItemEntity>() {
                let fished = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .item;
                Self::trigger_fished_item(player, fished);
            }
            world.send_entity_status(
                &self.entity,
                EntityStatus::FishingRodReelIn,
                ActorEventID::FishhookHookTime,
            );
            dmg = if hooked.get_entity().entity_type == &EntityType::ITEM {
                3
            } else {
                5
            };
        } else if self.nibble.load(Ordering::Relaxed) > 0 {
            self.catch_loot(&world, player, rod);
            dmg = 1;
        }

        if self.entity.on_ground.load(Ordering::Relaxed) {
            dmg = 2;
        }

        self.discard(Some(player));
        dmg
    }

    fn pull_entity(&self, owner: &Player, hooked: &dyn EntityBase) {
        if hooked.is_client_authoritative() {
            return;
        }
        let delta = owner.get_entity().pos.load() - self.entity.pos.load();
        hooked
            .get_entity()
            .add_velocity(delta.multiply(0.1, 0.1, 0.1));
    }

    fn trigger_fished_item(player: &Player, item: &Item) {
        player.trigger_advancement(AdvancementTrigger::FishedItem {
            item_id: format!("minecraft:{}", item.registry_key),
        });
    }

    fn catch_loot(&self, world: &Arc<World>, player: &Player, rod: &ItemStack) {
        let bobber_pos = self.entity.pos.load();
        let params = LootContextParameters {
            position: Some(bobber_pos),
            tool: Some(rod.clone()),
            this_entity: Some(self),
            world: Some(world),
            luck: self.luck as f32
                + player.living_entity.get_attribute_value(&Attributes::LUCK) as f32,
            ..Default::default()
        };
        let handle = world
            .server
            .upgrade()
            .and_then(|s| {
                s.datapack_manager
                    .get_loot_table("minecraft:gameplay/fishing")
            })
            .unwrap_or(LootTableHandle::Static(
                &pumpkin_data::loot_table::GAMEPLAY_FISHING,
            ));
        let seed = world
            .random
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_i64();
        let items = generate_loot_from_handle(&handle, seed, &params);
        let player_pos = player.get_entity().pos.load();
        let delta = player_pos - bobber_pos;
        let velocity = Vector3::new(
            delta.x * 0.1,
            delta.y * 0.1 + delta.length().sqrt() * 0.08,
            delta.z * 0.1,
        );

        for item_stack in items {
            if item_stack.is_empty() {
                continue;
            }
            if item_stack.item.has_tag(&tag::Item::MINECRAFT_FISHES) {
                player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::FishCaught as i32,
                    1,
                );
            }
            Self::trigger_fished_item(player, item_stack.item);
            let item_entity = ItemEntity::new_with_velocity(
                Entity::new(world.clone(), bobber_pos, &EntityType::ITEM),
                item_stack,
                velocity,
                0,
            );
            world.spawn_entity(Arc::new(item_entity));
            ExperienceOrbEntity::spawn_single(
                world,
                player_pos.add_raw(0.0, 0.5, 0.5),
                self.draw(|random| random.next_bounded_i32(6) + 1) as u32,
            );
        }
    }

    pub fn process_tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = &self.entity;
        let world = entity.world.load_full();
        self.owner.tick(entity);
        entity.tick(caller, server);
        if entity.is_removed() {
            return;
        }

        let owner_entity = self.owner.get(&world);
        let Some(owner) = owner_entity.as_ref().and_then(|owner| owner.get_player()) else {
            self.discard(None);
            return;
        };
        if self.should_stop_fishing(owner) {
            return;
        }

        if entity.on_ground.load(Ordering::Relaxed) {
            if self.life.fetch_add(1, Ordering::Relaxed) + 1 >= Self::MAX_GROUND_LIFE {
                self.discard(Some(owner));
                return;
            }
        } else {
            self.life.store(0, Ordering::Relaxed);
        }

        let block_pos = entity.block_pos.load();
        let liquid_height = Self::water_height(&world, &block_pos);
        let in_water = liquid_height > 0.0;
        let hooked_id = self.hooked_entity_id.load(Ordering::Relaxed);

        match self.state.load() {
            FishHookState::Flying => {
                if hooked_id != 0 {
                    entity.velocity.store(Vector3::default());
                    self.state.store(FishHookState::HookedInEntity);
                    return;
                }
                if in_water {
                    entity
                        .velocity
                        .store(entity.velocity.load().multiply(0.3, 0.2, 0.3));
                    self.state.store(FishHookState::Bobbing);
                    return;
                }
                self.check_collision(caller, &world, server);
            }
            FishHookState::HookedInEntity => {
                match world.get_entity_by_id(hooked_id) {
                    Some(hooked)
                        if !hooked.get_entity().is_removed()
                            && !hooked.is_spectator()
                            && hooked
                                .get_living_entity()
                                .is_none_or(|living| living.health.load() > 0.0) =>
                    {
                        let hooked = hooked.get_entity();
                        let mut pos = hooked.pos.load();
                        pos.y += f64::from(hooked.height()) * 0.8;
                        entity.set_pos(pos);
                    }
                    _ => {
                        self.set_hooked(None);
                        self.state.store(FishHookState::Flying);
                    }
                }
                return;
            }
            FishHookState::Bobbing => self.bob(&world, &block_pos, liquid_height),
        }

        if !in_water
            && !entity.on_ground.load(Ordering::Relaxed)
            && self.hooked_entity_id.load(Ordering::Relaxed) == 0
        {
            let mut velocity = entity.velocity.load();
            velocity.y -= Self::GRAVITY;
            entity.velocity.store(velocity);
        }

        entity.move_entity(caller, entity.velocity.load());
        entity.apply_effects_from_blocks(caller);
        update_rotation(entity, false);
        if self.state.load() == FishHookState::Flying
            && (entity.on_ground.load(Ordering::Relaxed)
                || entity.horizontal_collision.load(Ordering::Relaxed))
        {
            entity.velocity.store(Vector3::default());
        }
        entity
            .velocity
            .store(entity.velocity.load() * Self::INERTIA);
    }

    fn check_collision(&self, caller: &dyn EntityBase, world: &World, server: &Server) {
        let hit = get_hit_result_on_move_vector(
            caller,
            |other| {
                (other.can_be_hit_by_projectile() && self.owner.can_hit(world, other.get_entity()))
                    || (other.get_entity().is_alive()
                        && other.get_entity().entity_type == &EntityType::ITEM)
            },
            ClipBlock::Collider,
        );
        if let Some(hit) = hit {
            hit_target_or_deflect_self(caller, hit, server);
        }
    }

    fn bob(&self, world: &World, block_pos: &BlockPos, liquid_height: f32) {
        let entity = &self.entity;
        let movement = entity.velocity.load();
        let mut force =
            entity.pos.load().y + movement.y - f64::from(block_pos.0.y) - f64::from(liquid_height);
        if force.abs() < 0.01 && force != 0.0 {
            force += force.signum() * 0.1;
        }
        entity.velocity.store(Vector3::new(
            movement.x * 0.9,
            movement.y - force * f64::from(self.draw(RandomImpl::next_f32)) * 0.2,
            movement.z * 0.9,
        ));

        let open_water = (self.nibble.load(Ordering::Relaxed) <= 0
            && self.time_until_hooked.load(Ordering::Relaxed) <= 0)
            || (self.open_water.load(Ordering::Relaxed)
                && self.out_of_water_time.load(Ordering::Relaxed) < Self::MAX_OUT_OF_WATER_TIME
                && Self::calculate_open_water(world, block_pos));
        self.open_water.store(open_water, Ordering::Relaxed);

        let out_of_water = self.out_of_water_time.load(Ordering::Relaxed);
        if liquid_height > 0.0 {
            self.out_of_water_time
                .store((out_of_water - 1).max(0), Ordering::Relaxed);
            if self.biting.load(Ordering::Relaxed) {
                let mut velocity = entity.velocity.load();
                let seed =
                    self.entity.entity_uuid.as_u64_pair().1 ^ world.get_world_age().cast_unsigned();
                let (first, second) = self.draw_synced(|random| {
                    *random = LegacyRand::from_seed(seed);
                    (random.next_f32(), random.next_f32())
                });
                velocity.y -= 0.1 * f64::from(first) * f64::from(second);
                entity.velocity.store(velocity);
            }
            self.catching_fish(world, block_pos);
        } else {
            self.out_of_water_time.store(
                (out_of_water + 1).min(Self::MAX_OUT_OF_WATER_TIME),
                Ordering::Relaxed,
            );
        }
    }

    fn catching_fish(&self, world: &World, block_pos: &BlockPos) {
        let above = block_pos.up();
        let mut fishing_speed = 1;
        if self.draw(RandomImpl::next_f32) < 0.25 && world.is_raining_at(&above) {
            fishing_speed += 1;
        }
        if self.draw(RandomImpl::next_f32) < 0.5 && !world.can_see_sky(&above) {
            fishing_speed -= 1;
        }

        let nibble = self.nibble.load(Ordering::Relaxed);
        let time_until_hooked = self.time_until_hooked.load(Ordering::Relaxed);
        let time_until_lured = self.time_until_lured.load(Ordering::Relaxed);
        if nibble > 0 {
            self.nibble.store(nibble - 1, Ordering::Relaxed);
            if nibble == 1 {
                self.time_until_lured.store(0, Ordering::Relaxed);
                self.time_until_hooked.store(0, Ordering::Relaxed);
                self.set_biting(false);
            }
        } else if time_until_hooked > 0 {
            let remaining = time_until_hooked - fishing_speed;
            self.time_until_hooked.store(remaining, Ordering::Relaxed);
            if remaining > 0 {
                self.swim_toward_hook(world, remaining);
            } else {
                self.bite(world);
            }
        } else if time_until_lured > 0 {
            let remaining = time_until_lured - fishing_speed;
            self.time_until_lured.store(remaining, Ordering::Relaxed);
            self.tease(world, remaining);
            if remaining <= 0 {
                self.fish_angle
                    .store(self.draw(|random| random.next_inbetween_f32(0.0, 360.0)));
                self.time_until_hooked.store(
                    self.draw(|random| random.next_inbetween_i32(20, 80)),
                    Ordering::Relaxed,
                );
            }
        } else {
            self.time_until_lured.store(
                self.draw(|random| random.next_inbetween_i32(100, 600)) - self.lure_speed,
                Ordering::Relaxed,
            );
        }
    }

    fn swim_toward_hook(&self, world: &World, time_until_hooked: i32) {
        let spread = self.draw(|random| random.next_triangular(0.0, 9.188));
        let fish_angle = self.fish_angle.load() + spread as f32;
        self.fish_angle.store(fish_angle);

        let angle = fish_angle.to_radians();
        let (sin, cos) = (math::sin(angle), math::cos(angle));
        let pos = self.entity.pos.load();
        let fish = Vector3::new(
            pos.x + f64::from(sin * time_until_hooked as f32 * 0.1),
            pos.y.floor() + 1.0,
            pos.z + f64::from(cos * time_until_hooked as f32 * 0.1),
        );
        if !Self::is_source_water(world, &BlockPos::containing(fish.x, fish.y - 1.0, fish.z)) {
            return;
        }

        if self.draw(RandomImpl::next_f32) < 0.15 {
            world.spawn_particle(
                Vector3::new(fish.x, fish.y - 0.1, fish.z),
                Vector3::new(sin, 0.1, cos),
                0.0,
                1,
                Particle::Bubble,
            );
        }
        let (x_movement, z_movement) = (sin * 0.04, cos * 0.04);
        for offset in [
            Vector3::new(z_movement, 0.01, -x_movement),
            Vector3::new(-z_movement, 0.01, x_movement),
        ] {
            world.spawn_particle(fish, offset, 1.0, 0, Particle::Fishing);
        }
    }

    fn tease(&self, world: &World, time_until_lured: i32) {
        let chance = 0.15
            + match time_until_lured {
                ..20 => (20 - time_until_lured) as f32 * 0.05,
                20..40 => (40 - time_until_lured) as f32 * 0.02,
                40..60 => (60 - time_until_lured) as f32 * 0.01,
                _ => 0.0,
            };
        if self.draw(RandomImpl::next_f32) >= chance {
            return;
        }

        let angle = self
            .draw(|random| random.next_inbetween_f32(0.0, 360.0))
            .to_radians();
        let (sin, cos) = (math::sin(angle), math::cos(angle));
        let distance = self.draw(|random| random.next_inbetween_f32(25.0, 60.0));
        let pos = self.entity.pos.load();
        let fish = Vector3::new(
            pos.x + f64::from(sin * distance) * 0.1,
            pos.y.floor() + 1.0,
            pos.z + f64::from(cos * distance) * 0.1,
        );
        if Self::is_source_water(world, &BlockPos::containing(fish.x, fish.y - 1.0, fish.z)) {
            world.spawn_particle(
                fish,
                Vector3::new(0.1, 0.0, 0.1),
                0.0,
                2 + self.draw(|random| random.next_bounded_i32(2)),
                Particle::Splash,
            );
        }
    }

    fn bite(&self, world: &World) {
        let pos = self.entity.pos.load();
        world.play_sound_fine(
            Sound::EntityFishingBobberSplash,
            SoundCategory::Neutral,
            &pos,
            0.25,
            1.0 + self.draw(|random| random.next_f32() - random.next_f32()) * 0.4,
        );
        let width = self.entity.width();
        let surface = Vector3::new(pos.x, pos.y + 0.5, pos.z);
        for particle in [Particle::Bubble, Particle::Fishing] {
            world.spawn_particle(
                surface,
                Vector3::new(width, 0.0, width),
                0.2,
                (1.0 + width * 20.0) as i32,
                particle,
            );
        }
        self.nibble.store(
            self.draw(|random| random.next_inbetween_i32(20, 40)),
            Ordering::Relaxed,
        );
        self.set_biting(true);
    }

    fn calculate_open_water(world: &World, block_pos: &BlockPos) -> bool {
        let mut previous = OpenWaterType::Invalid;
        for y in -1..=2 {
            let layer = Self::open_water_type_for_layer(world, block_pos, y);
            match layer {
                OpenWaterType::AboveWater if previous == OpenWaterType::Invalid => return false,
                OpenWaterType::InsideWater if previous == OpenWaterType::AboveWater => {
                    return false;
                }
                OpenWaterType::Invalid => return false,
                _ => {}
            }
            previous = layer;
        }
        true
    }

    fn open_water_type_for_layer(world: &World, center: &BlockPos, y: i32) -> OpenWaterType {
        let mut layer = None;
        for x in -2..=2 {
            for z in -2..=2 {
                let pos = BlockPos::new(center.0.x + x, center.0.y + y, center.0.z + z);
                let block = Self::open_water_type_for_block(world, &pos);
                if layer.is_some_and(|layer| layer != block) {
                    return OpenWaterType::Invalid;
                }
                layer = Some(block);
            }
        }
        layer.unwrap_or(OpenWaterType::Invalid)
    }

    fn open_water_type_for_block(world: &World, pos: &BlockPos) -> OpenWaterType {
        let (block, state) = world.get_block_and_state(pos);
        if state.is_air() || block == &Block::LILY_PAD {
            return OpenWaterType::AboveWater;
        }
        if Self::is_source_water(world, pos) && state.get_block_collision_shapes().next().is_none()
        {
            OpenWaterType::InsideWater
        } else {
            OpenWaterType::Invalid
        }
    }
}

impl EntityBase for FishingBobberEntity {
    fn should_bounce_on_world_border(&self) -> bool {
        true
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.owner)
    }

    fn entity_bedrock_spawn_metadata(
        &self,
    ) -> Option<pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList> {
        let mut meta =
            pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
        meta.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::OWNER,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int64(i64::from(
                self.owner
                    .get(&self.entity.world.load())
                    .map_or(0, |owner| owner.get_entity().entity_id),
            )),
        );
        Some(meta)
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn can_use_portal(&self) -> bool {
        false
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
    fn on_hit(&self, hit: ProjectileHit) {
        match hit {
            ProjectileHit::Entity { entity, .. } => self.set_hooked(Some(entity.get_entity())),
            ProjectileHit::Block { hit_pos, .. } => {
                let entity = &self.entity;
                let distance = (hit_pos - entity.pos.load()).length_squared();
                let velocity = entity.velocity.load().normalize() * distance;
                entity.velocity.store(velocity);
            }
        }
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        self.process_tick(caller, server);
    }
}
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use pumpkin_data::{
        Block, dimension::Dimension, entity::EntityType, item::Item, item_stack::ItemStack,
    };
    use pumpkin_inventory::Inventory;
    use pumpkin_util::math::boundingbox::BoundingBox;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    use super::FishingBobberEntity;
    use crate::entity::ai::test_support::{java_sound_recipient, server};
    use crate::entity::item::ItemEntity;
    use crate::entity::player::Player;
    use crate::entity::{Entity, EntityBase};
    use crate::server::Server;
    use crate::world::World;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Pond {
        server: Arc<Server>,
        world: Arc<World>,
        player: Arc<Player>,
        _folder: tempfile::TempDir,
        _peer: tokio::io::DuplexStream,
    }

    async fn pond(radius: i32) -> Result<Pond, Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        for x in 8 - radius..=8 + radius {
            for z in 8 - radius..=8 + radius {
                for (y, block) in [(63, Block::STONE), (64, Block::WATER)] {
                    world.set_block_state(
                        &BlockPos::new(x, y, z),
                        block.default_state.id,
                        BlockFlags::FORCE_STATE,
                    );
                }
            }
        }
        let (player, peer) = java_sound_recipient(&server, &world, "FishingTest")?;
        player
            .living_entity
            .entity
            .set_pos(Vector3::new(8.5, 66.0, 4.5));
        let selected = usize::from(player.inventory.get_selected_slot());
        player
            .inventory
            .set_stack(selected, ItemStack::new(1, &Item::FISHING_ROD));
        Ok(Pond {
            server,
            world,
            player,
            _folder: folder,
            _peer: peer,
        })
    }

    impl Pond {
        fn cast(&self, velocity: Vector3<f64>) -> Arc<FishingBobberEntity> {
            let entity = Entity::new(
                self.world.clone(),
                Vector3::new(8.5, 65.5, 8.5),
                &EntityType::FISHING_BOBBER,
            );
            let bobber = Arc::new(FishingBobberEntity::new_with_rod(
                entity,
                &self.player,
                0,
                0,
            ));
            bobber.entity.set_pos(Vector3::new(8.5, 65.5, 8.5));
            bobber.entity.velocity.store(velocity);
            bobber
        }

        fn tick(&self, bobber: &Arc<FishingBobberEntity>, times: i32) {
            let caller: Arc<dyn EntityBase> = bobber.clone();
            for _ in 0..times {
                caller.tick(caller.as_ref(), &self.server);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fast_cast_names_its_owner_and_floats_in_shallow_water() -> TestResult {
        let pond = pond(2).await?;
        let bobber = pond.cast(Vector3::new(0.0, -0.8, 0.0));
        pond.tick(&bobber, 60);

        assert_eq!(
            bobber.entity.data.load(Ordering::Relaxed),
            pond.player.living_entity.entity.entity_id
        );
        assert!(!bobber.entity.removed.load(Ordering::Relaxed));
        let y = bobber.entity.pos.load().y;
        assert!(y > 64.4 && y < 65.2, "bobber rests at {y}");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fish_bites_and_can_be_reeled_in() -> TestResult {
        let pond = pond(2).await?;
        let bobber = pond.cast(Vector3::default());
        for _ in 0..3000 {
            pond.tick(&bobber, 1);
            if bobber.nibble.load(Ordering::Relaxed) > 0 {
                break;
            }
        }
        assert!(bobber.nibble.load(Ordering::Relaxed) > 0, "nothing bit");

        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        assert_eq!(bobber.reel_in(&pond.player, &rod), 1);
        assert!(bobber.entity.removed.load(Ordering::Relaxed));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_wide_pool_counts_as_open_water() -> TestResult {
        let deepen = |pond: &Pond, radius: i32| {
            for x in 8 - radius..=8 + radius {
                for z in 8 - radius..=8 + radius {
                    pond.world.set_block_state(
                        &BlockPos::new(x, 63, z),
                        Block::WATER.default_state.id,
                        BlockFlags::FORCE_STATE,
                    );
                }
            }
        };
        let surface = BlockPos::new(8, 64, 8);
        let wide = pond(2).await?;
        deepen(&wide, 2);
        assert!(FishingBobberEntity::calculate_open_water(
            &wide.world,
            &surface
        ));
        let narrow = pond(1).await?;
        deepen(&narrow, 1);
        assert!(!FishingBobberEntity::calculate_open_water(
            &narrow.world,
            &surface
        ));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn catches_vary_between_reels() -> TestResult {
        let pond = pond(2).await?;
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        for _ in 0..60 {
            let bobber = pond.cast(Vector3::default());
            bobber.nibble.store(20, Ordering::Relaxed);
            bobber.reel_in(&pond.player, &rod);
        }

        let area = BoundingBox::new(Vector3::new(0.0, 56.0, 0.0), Vector3::new(16.0, 72.0, 16.0));
        let caught: std::collections::HashSet<u16> = pond
            .world
            .get_all_at_box(&area)
            .iter()
            .filter_map(|found| {
                let item = found.cast_any().downcast_ref::<ItemEntity>()?;
                let stack = item.get_item_stack().lock().ok()?;
                Some(stack.item.id)
            })
            .collect();
        assert!(caught.len() > 1, "only caught {caught:?}");
        let count = |entity_type: &EntityType| {
            pond.world
                .get_all_at_box(&area)
                .iter()
                .filter(|found| found.get_entity().entity_type == entity_type)
                .count()
        };
        assert_eq!(count(&EntityType::EXPERIENCE_ORB), count(&EntityType::ITEM));
        Ok(())
    }
}
