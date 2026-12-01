use super::poi;
use pumpkin_data::{
    Block, BlockDirection, BlockState,
    block_properties::{HorizontalAxis, NetherPortalLikeProperties},
    tag,
    tag::Taggable,
};
use pumpkin_util::math::{
    boundingbox::{BoundingBox, EntityDimensions},
    position::BlockPos,
    vector2::Vector2,
    vector3::Vector3,
};
use pumpkin_world::{chunk::ChunkHeightmapType, world::BlockFlags};
use std::sync::Arc;

use crate::{entity::EntityBase, world::World};

const SEARCH_RADIUS_NETHER: i32 = 16;
const SEARCH_RADIUS_OVERWORLD: i32 = 128;
pub const PORTAL_CREATE_RADIUS: i32 = 16;
const FRAME_WIDTH_END: i32 = 3;
pub const PORTAL_CREATE_BLOCK_REACH: i32 = PORTAL_CREATE_RADIUS + FRAME_WIDTH_END - 1;
const SAFE_TRAVEL_MAX_ENTITY_XY: f32 = 4.0;

#[derive(Debug, Clone)]
pub struct PortalSearchResult {
    pub lower_corner: BlockPos,
    pub axis: HorizontalAxis,
    pub width: u32,
    pub height: u32,
}

impl PortalSearchResult {
    #[must_use]
    pub fn get_teleport_position(&self) -> Vector3<f64> {
        let x = f64::from(self.lower_corner.0.x);
        let y = f64::from(self.lower_corner.0.y);
        let z = f64::from(self.lower_corner.0.z);

        match self.axis {
            HorizontalAxis::X => Vector3::new(x + f64::from(self.width) / 2.0, y, z + 0.5),
            HorizontalAxis::Z => Vector3::new(x + 0.5, y, z + f64::from(self.width) / 2.0),
        }
    }

    /// Calculates the yaw adjustment when teleporting between portals with different axes.
    /// Returns the new yaw value for the entity.
    #[must_use]
    pub fn calculate_teleport_yaw(
        &self,
        current_yaw: f32,
        source_axis: Option<HorizontalAxis>,
    ) -> f32 {
        let Some(src_axis) = source_axis else {
            return current_yaw;
        };

        if src_axis == self.axis {
            return current_yaw;
        }

        // Axis changed, rotate yaw by 90 degrees
        // X axis portal faces East/West, Z axis portal faces North/South
        match (src_axis, self.axis) {
            (HorizontalAxis::X, HorizontalAxis::Z) => current_yaw + 90.0,
            (HorizontalAxis::Z, HorizontalAxis::X) => current_yaw - 90.0,
            _ => current_yaw,
        }
    }

    #[must_use]
    pub fn largest_around(world: &World, center: BlockPos, axis: HorizontalAxis) -> Self {
        let (along_limit, up_limit) = (
            NetherPortal::MAX_WIDTH as i32,
            NetherPortal::MAX_HEIGHT as i32,
        );
        let state_id = world.get_block_state_id(&center);
        let at = |along: i32, up: i32| match axis {
            HorizontalAxis::X => BlockPos::new(center.0.x + along, center.0.y + up, center.0.z),
            HorizontalAxis::Z => BlockPos::new(center.0.x, center.0.y + up, center.0.z + along),
        };
        let reach = |along: i32, up: i32, along_step: i32, up_step: i32, limit: i32| {
            let mut count = 0;
            while count < limit
                && world.get_block_state_id(&at(
                    along + along_step * (count + 1),
                    up + up_step * (count + 1),
                )) == state_id
            {
                count += 1;
            }
            count
        };

        let negative = reach(0, 0, -1, 0, along_limit);
        let positive = reach(0, 0, 1, 0, along_limit);
        let center_index = negative as usize;
        let mut bounds = vec![(0, 0); center_index + 1 + positive as usize];
        bounds[center_index] = (reach(0, 0, 0, -1, up_limit), reach(0, 0, 0, 1, up_limit));
        let center_row = bounds[center_index].0;

        for i in 1..=negative {
            let (down, up) = bounds[center_index - (i as usize - 1)];
            bounds[center_index - i as usize] = (reach(-i, 0, 0, -1, down), reach(-i, 0, 0, 1, up));
        }
        for i in 1..=positive {
            let (down, up) = bounds[center_index + i as usize - 1];
            bounds[center_index + i as usize] = (reach(i, 0, 0, -1, down), reach(i, 0, 0, 1, up));
        }

        let (mut min_along, mut min_up, mut size_along, mut size_up) = (0, 0, 0, 0);
        let mut columns = vec![0; bounds.len()];
        for row in (0..=center_row).rev() {
            for (column, &(down, up)) in columns.iter_mut().zip(&bounds) {
                let (low, high) = (center_row - down, center_row + up);
                *column = if (low..=high).contains(&row) {
                    high + 1 - row
                } else {
                    0
                };
            }

            let ((start, end), height) = max_rectangle_location(&columns);
            let width = 1 + end - start;
            if width * height > size_along * size_up {
                min_along = start;
                min_up = row;
                size_along = width;
                size_up = height;
            }
        }

        Self {
            lower_corner: at(min_along - center_index as i32, min_up - center_row),
            axis,
            width: size_along as u32,
            height: size_up as u32,
        }
    }

    #[must_use]
    pub fn entity_pos_in_portal(
        &self,
        entity_pos: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> Vector3<f64> {
        let portal_width = f64::from(self.width) - f64::from(dimensions.width);
        let portal_height = f64::from(self.height) - f64::from(dimensions.height);
        let lower = self.lower_corner.0;

        let (along, lower_along, forward, lower_forward) = match self.axis {
            HorizontalAxis::X => (entity_pos.x, lower.x, entity_pos.z, lower.z),
            HorizontalAxis::Z => (entity_pos.z, lower.z, entity_pos.x, lower.x),
        };

        let relative_right = if portal_width > 0.0 {
            let start = f64::from(lower_along) + f64::from(dimensions.width) / 2.0;
            ((along - start) / portal_width).clamp(0.0, 1.0)
        } else {
            0.5
        };

        let relative_up = if portal_height > 0.0 {
            ((entity_pos.y - f64::from(lower.y)) / portal_height).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let relative_forward = forward - (f64::from(lower_forward) + 0.5);

        Vector3::new(relative_right, relative_up, relative_forward)
    }

    #[must_use]
    pub fn calculate_exit_position(
        &self,
        relative_pos: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> Vector3<f64> {
        let entity_width = f64::from(dimensions.width);
        let offset_right =
            (f64::from(self.width) - entity_width).mul_add(relative_pos.x, entity_width / 2.0);
        let offset_up = (f64::from(self.height) - f64::from(dimensions.height)) * relative_pos.y;
        let offset_forward = 0.5 + relative_pos.z;
        let lower = self.lower_corner.0;

        match self.axis {
            HorizontalAxis::X => Vector3::new(
                f64::from(lower.x) + offset_right,
                f64::from(lower.y) + offset_up,
                f64::from(lower.z) + offset_forward,
            ),
            HorizontalAxis::Z => Vector3::new(
                f64::from(lower.x) + offset_forward,
                f64::from(lower.y) + offset_up,
                f64::from(lower.z) + offset_right,
            ),
        }
    }

    pub fn find_collision_free_position(
        world: &World,
        bottom_center: Vector3<f64>,
        entity: &dyn EntityBase,
        dimensions: &EntityDimensions,
    ) -> Vector3<f64> {
        if dimensions.width > SAFE_TRAVEL_MAX_ENTITY_XY
            || dimensions.height > SAFE_TRAVEL_MAX_ENTITY_XY
        {
            return bottom_center;
        }

        let width = f64::from(dimensions.width);
        let height = f64::from(dimensions.height);
        let half_height = height / 2.0;
        let center = bottom_center.add_raw(0.0, half_height, 0.0);
        let allowed_centers = BoundingBox::of_size(center, width, 0.0, width)
            .expand_towards(0.0, 1.0, 0.0)
            .expand_all(1.0E-6);
        world
            .find_free_position(
                entity,
                &allowed_centers,
                center,
                Vector3::new(width, height, width),
            )
            .map_or(bottom_center, |free| free.add_raw(0.0, -half_height, 0.0))
    }
}

fn max_rectangle_location(columns: &[i32]) -> ((i32, i32), i32) {
    let (mut max_start, mut max_end, mut max_height) = (0, 0, 0);
    let mut stack = vec![0];

    for column in 1..=columns.len() {
        let height = columns.get(column).copied().unwrap_or(0);

        while let Some(&top) = stack.last() {
            let stack_height = columns[top];
            if height >= stack_height {
                stack.push(column);
                break;
            }

            stack.pop();
            let start = stack.last().map_or(0, |&top| top + 1);
            if stack_height * (column - start) as i32 > max_height * (max_end - max_start) as i32 {
                max_end = column;
                max_start = start;
                max_height = stack_height;
            }
        }

        if stack.is_empty() {
            stack.push(column);
        }
    }

    ((max_start as i32, max_end as i32 - 1), max_height)
}

pub struct NetherPortal {
    axis: HorizontalAxis,
    found_portal_blocks: u32,
    right_dir: BlockDirection,
    lower_corner: BlockPos,
    width: u32,
    height: u32,
}

impl NetherPortal {
    const MIN_WIDTH: u32 = 2;
    const MAX_WIDTH: u32 = 21;
    const MAX_HEIGHT: u32 = 21;
    const MIN_HEIGHT: u32 = 3;

    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.width >= Self::MIN_WIDTH
            && self.width <= Self::MAX_WIDTH
            && self.height >= Self::MIN_HEIGHT
            && self.height <= Self::MAX_HEIGHT
    }

    #[must_use]
    pub const fn was_already_valid(&self) -> bool {
        self.is_valid() && self.found_portal_blocks == self.width * self.height
    }

    pub fn create(&self, world: &Arc<World>) {
        let mut props = NetherPortalLikeProperties::default(&Block::NETHER_PORTAL);
        props.axis = self.axis;
        let state = props.to_state_id(&Block::NETHER_PORTAL);
        let blocks = BlockPos::iterate(
            self.lower_corner,
            self.lower_corner
                .offset_dir(BlockDirection::Up.to_offset(), self.height as i32 - 1)
                .offset_dir(self.right_dir.to_offset(), self.width as i32 - 1),
        );

        for pos in blocks {
            world.set_block_state(
                &pos,
                state,
                BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
            world
                .portal_poi
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .add_portal(pos);
        }
    }

    pub fn get_new_portal(
        world: &World,
        pos: &BlockPos,
        first_axis: HorizontalAxis,
    ) -> Option<Self> {
        let is_empty_shape = |portal: &Self| portal.is_valid() && portal.found_portal_blocks == 0;
        if let Some(portal) = Self::get_on_axis(world, pos, first_axis)
            && is_empty_shape(&portal)
        {
            return Some(portal);
        }
        let next_axis = if first_axis == HorizontalAxis::X {
            HorizontalAxis::Z
        } else {
            HorizontalAxis::X
        };
        Self::get_on_axis(world, pos, next_axis).filter(is_empty_shape)
    }

    pub fn get_on_axis(world: &World, pos: &BlockPos, axis: HorizontalAxis) -> Option<Self> {
        let right_dir = if axis == HorizontalAxis::X {
            BlockDirection::West
        } else {
            BlockDirection::South
        };
        let lower_corner = Self::calculate_bottom_left(world, right_dir, *pos)?;
        let width = Self::calculate_width(world, lower_corner, right_dir);
        if width == 0 {
            return None;
        }
        let mut found_portal_blocks = 0;
        let height = Self::calculate_height(
            world,
            lower_corner,
            right_dir,
            width,
            &mut found_portal_blocks,
        );
        Some(Self {
            axis,
            found_portal_blocks,
            right_dir,
            lower_corner,
            width,
            height,
        })
    }

    fn calculate_bottom_left(
        world: &World,
        right_dir: BlockDirection,
        mut pos: BlockPos,
    ) -> Option<BlockPos> {
        let min_y = world.min_y.max(pos.0.y - Self::MAX_HEIGHT as i32);
        while pos.0.y > min_y && Self::is_empty(world, &pos.down()) {
            pos = pos.down();
        }
        let left_dir = right_dir.opposite();
        let edge = Self::distance_until_edge_above_frame(world, pos, left_dir) as i32 - 1;
        (edge >= 0).then(|| pos.offset_dir(left_dir.to_offset(), edge))
    }

    fn calculate_width(world: &World, lower_corner: BlockPos, right_dir: BlockDirection) -> u32 {
        let width = Self::distance_until_edge_above_frame(world, lower_corner, right_dir);
        if (Self::MIN_WIDTH..=Self::MAX_WIDTH).contains(&width) {
            width
        } else {
            0
        }
    }

    fn distance_until_edge_above_frame(
        world: &World,
        pos: BlockPos,
        direction: BlockDirection,
    ) -> u32 {
        for width in 0..=Self::MAX_WIDTH {
            let column = pos.offset_dir(direction.to_offset(), width as i32);
            if !Self::is_empty(world, &column) {
                if Self::is_frame(world, &column) {
                    return width;
                }
                break;
            }
            if !Self::is_frame(world, &column.down()) {
                break;
            }
        }
        0
    }

    fn calculate_height(
        world: &World,
        lower_corner: BlockPos,
        right_dir: BlockDirection,
        width: u32,
        found_portal_blocks: &mut u32,
    ) -> u32 {
        let height =
            Self::distance_until_top(world, lower_corner, right_dir, width, found_portal_blocks);
        if (Self::MIN_HEIGHT..=Self::MAX_HEIGHT).contains(&height)
            && Self::has_top_frame(world, lower_corner, right_dir, width, height)
        {
            height
        } else {
            0
        }
    }

    fn has_top_frame(
        world: &World,
        lower_corner: BlockPos,
        right_dir: BlockDirection,
        width: u32,
        height: u32,
    ) -> bool {
        (0..width).all(|i| {
            Self::is_frame(
                world,
                &lower_corner
                    .offset_dir(BlockDirection::Up.to_offset(), height as i32)
                    .offset_dir(right_dir.to_offset(), i as i32),
            )
        })
    }

    fn distance_until_top(
        world: &World,
        lower_corner: BlockPos,
        right_dir: BlockDirection,
        width: u32,
        found_portal_blocks: &mut u32,
    ) -> u32 {
        for height in 0..Self::MAX_HEIGHT {
            let row = lower_corner.offset_dir(BlockDirection::Up.to_offset(), height as i32);
            if !Self::is_frame(world, &row.offset_dir(right_dir.to_offset(), -1))
                || !Self::is_frame(world, &row.offset_dir(right_dir.to_offset(), width as i32))
            {
                return height;
            }

            for i in 0..width {
                let pos = row.offset_dir(right_dir.to_offset(), i as i32);
                if !Self::is_empty(world, &pos) {
                    return height;
                }
                if world.get_block(&pos) == &Block::NETHER_PORTAL {
                    *found_portal_blocks += 1;
                }
            }
        }
        Self::MAX_HEIGHT
    }

    fn is_empty(world: &World, pos: &BlockPos) -> bool {
        let (block, state) = world.get_block_and_state(pos);
        state.is_air()
            || block.has_tag(&tag::Block::MINECRAFT_FIRE)
            || block == &Block::NETHER_PORTAL
    }

    fn is_frame(world: &World, pos: &BlockPos) -> bool {
        world
            .get_block(pos)
            .has_tag(&tag::Block::MINECRAFT_NETHER_PORTAL_FRAME)
    }

    #[must_use]
    pub fn axis_at(world: &World, pos: &BlockPos) -> Option<HorizontalAxis> {
        let (block, state) = world.get_block_and_state(pos);
        (block == &Block::NETHER_PORTAL)
            .then(|| NetherPortalLikeProperties::from_state_id(state.id).axis)
    }

    pub async fn search_for_portal(
        world: &Arc<World>,
        target_pos: BlockPos,
        to_nether: bool,
    ) -> Option<BlockPos> {
        tracing::debug!(
            "Searching for portal in {:?} around {:?}",
            world.dimension.minecraft_name,
            target_pos
        );
        let search_radius = if to_nether {
            SEARCH_RADIUS_NETHER
        } else {
            SEARCH_RADIUS_OVERWORLD
        };

        let portal_positions = {
            let mut poi_storage = world
                .portal_poi
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            poi_storage.get_in_square(target_pos, search_radius, Some(poi::POI_TYPE_NETHER_PORTAL))
        };

        let mut candidate_chunks: Vec<Vector2<i32>> = Vec::new();
        for pos in &portal_positions {
            let chunk = Vector2::new(pos.0.x >> 4, pos.0.z >> 4);
            if !candidate_chunks.contains(&chunk) {
                candidate_chunks.push(chunk);
            }
        }
        for chunk in &candidate_chunks {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    world
                        .level
                        .get_or_fetch_chunk(Vector2::new(chunk.x + dx, chunk.y + dz), |_| ())
                        .await;
                }
            }
        }

        let worldborder = world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        portal_positions
            .into_iter()
            .filter(|pos| worldborder.contains(f64::from(pos.0.x), f64::from(pos.0.z)))
            .filter(|pos| world.get_block(pos) == &Block::NETHER_PORTAL)
            .min_by_key(|pos| {
                (
                    target_pos.0.squared_distance_to(pos.0.x, pos.0.y, pos.0.z),
                    pos.0.y,
                )
            })
    }

    pub fn find_safe_location(
        world: &Arc<World>,
        origin: BlockPos,
        axis: HorizontalAxis,
    ) -> Option<(BlockPos, bool)> {
        tracing::debug!(
            "Finding safe location for portal in {:?} around {:?}",
            world.dimension.minecraft_name,
            origin
        );
        let min_y = world.min_y;
        let max_y = min_y + world.dimension.height - 1;
        let max_placeable_y = max_y.min(min_y + world.dimension.logical_height - 1);
        let worldborder = world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let step = if axis == HorizontalAxis::X {
            BlockDirection::East
        } else {
            BlockDirection::South
        }
        .to_offset();

        let mut closest_full: Option<(BlockPos, i32)> = None;
        let mut closest_partial: Option<(BlockPos, i32)> = None;

        for (x, z) in spiral_around(origin, PORTAL_CREATE_RADIUS) {
            if !worldborder.contains(f64::from(x), f64::from(z))
                || !worldborder.contains(f64::from(x + step.x), f64::from(z + step.z))
            {
                continue;
            }

            let height = (world.get_heightmap_height(ChunkHeightmapType::MotionBlocking, x, z) + 1)
                .min(max_placeable_y);

            let mut y = height;
            while y >= min_y {
                if Self::is_valid_portal_air(world.get_block_state(&BlockPos::new(x, y, z))) {
                    let first_empty_y = y;
                    while y > min_y
                        && Self::is_valid_portal_air(world.get_block_state(&BlockPos::new(
                            x,
                            y - 1,
                            z,
                        )))
                    {
                        y -= 1;
                    }

                    let delta_y = first_empty_y - y;
                    if y + 4 <= max_placeable_y && (delta_y <= 0 || delta_y >= 3) {
                        let pos = BlockPos::new(x, y, z);
                        if Self::is_valid_portal_pos(world, pos, axis, 0) {
                            let distance = origin.0.squared_distance_to(x, y, z);
                            if closest_full.is_none_or(|(_, closest)| closest > distance)
                                && Self::is_valid_portal_pos(world, pos, axis, -1)
                                && Self::is_valid_portal_pos(world, pos, axis, 1)
                            {
                                closest_full = Some((pos, distance));
                            }

                            if closest_full.is_none()
                                && closest_partial.is_none_or(|(_, closest)| closest > distance)
                            {
                                closest_partial = Some((pos, distance));
                            }
                        }
                    }
                }
                y -= 1;
            }
        }

        if let Some((pos, _)) = closest_full.or(closest_partial) {
            return Some((pos, false));
        }

        let min_start_y = (min_y + 1).max(70);
        let max_start_y = max_placeable_y - 9;
        if max_start_y < min_start_y {
            return None;
        }

        let (x, z) = worldborder.clamp_block(origin.0.x - step.x, origin.0.z - step.z);
        Some((
            BlockPos::new(x, origin.0.y.clamp(min_start_y, max_start_y), z),
            true,
        ))
    }

    const fn is_valid_portal_air(state: &BlockState) -> bool {
        state.replaceable() && !state.is_liquid()
    }

    fn is_valid_portal_pos(
        world: &Arc<World>,
        floor_pos: BlockPos,
        axis: HorizontalAxis,
        perpendicular_offset: i32,
    ) -> bool {
        let direction = if axis == HorizontalAxis::X {
            BlockDirection::East
        } else {
            BlockDirection::South // Fixed: positive Z direction
        };
        let perpendicular = if axis == HorizontalAxis::X {
            BlockDirection::South // Fixed: East.rotateYClockwise()
        } else {
            BlockDirection::West // Fixed: South.rotateYClockwise()
        };

        for portal_dir in -1..3 {
            for height in -1..4 {
                let pos = floor_pos
                    .offset_dir(direction.to_offset(), portal_dir)
                    .offset_dir(perpendicular.to_offset(), perpendicular_offset)
                    .offset_dir(BlockDirection::Up.to_offset(), height);

                let state = world.get_block_state(&pos);

                if height < 0 {
                    if !state.is_solid() {
                        return false;
                    }
                } else if !Self::is_valid_portal_air(state) {
                    return false;
                }
            }
        }

        true
    }

    pub fn build_portal_frame(
        world: &Arc<World>,
        lower_corner: BlockPos,
        axis: HorizontalAxis,
        is_fallback: bool,
    ) {
        let direction = if axis == HorizontalAxis::X {
            BlockDirection::East
        } else {
            BlockDirection::South // Fixed: positive Z direction
        };
        let perpendicular = if axis == HorizontalAxis::X {
            BlockDirection::South // Fixed: East.rotateYClockwise()
        } else {
            BlockDirection::West // Fixed: South.rotateYClockwise()
        };

        let obsidian_state = Block::OBSIDIAN.default_state.id;
        let air_state = Block::AIR.default_state.id;

        if is_fallback {
            // Clear area around the portal matching vanilla exactly:
            // perpendicular: -1, 0, 1 (3 blocks)
            // portal_dir: 0, 1 (2 blocks - portal interior only)
            // height: -1, 0, 1, 2 (4 blocks)
            for perp in -1..2 {
                for portal_dir in 0..2 {
                    for height in -1..3 {
                        let pos = lower_corner
                            .offset_dir(direction.to_offset(), portal_dir)
                            .offset_dir(perpendicular.to_offset(), perp)
                            .offset_dir(BlockDirection::Up.to_offset(), height);

                        let state = if height < 0 {
                            obsidian_state
                        } else {
                            air_state
                        };
                        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
                    }
                }
            }
        }

        for portal_dir in -1..3 {
            for height in -1..4 {
                if portal_dir == -1 || portal_dir == 2 || height == -1 || height == 3 {
                    let pos = lower_corner
                        .offset_dir(direction.to_offset(), portal_dir)
                        .offset_dir(BlockDirection::Up.to_offset(), height);
                    world.set_block_state(&pos, obsidian_state, BlockFlags::NOTIFY_ALL);
                }
            }
        }

        let mut props = NetherPortalLikeProperties::default(&Block::NETHER_PORTAL);
        props.axis = axis;
        let portal_state = props.to_state_id(&Block::NETHER_PORTAL);

        for x in 0..2 {
            for y in 0..3 {
                let pos = lower_corner
                    .offset_dir(direction.to_offset(), x)
                    .offset_dir(BlockDirection::Up.to_offset(), y);
                world.set_block_state(
                    &pos,
                    portal_state,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
                );
                world
                    .portal_poi
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .add_portal(pos);
            }
        }
    }
}

fn spiral_around(center: BlockPos, radius: i32) -> impl Iterator<Item = (i32, i32)> {
    const DIRECTIONS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let legs = 4 * radius;
    let (mut x, mut z) = (center.0.x, center.0.z + 1);
    let mut leg = -1;
    let mut leg_size = 0;
    let mut leg_index = 0;
    std::iter::from_fn(move || {
        let (dx, dz) = DIRECTIONS[((leg + 4) % 4) as usize];
        x += dx;
        z += dz;
        if leg_index >= leg_size {
            if leg >= legs {
                return None;
            }
            leg += 1;
            leg_index = 0;
            leg_size = leg / 2 + 1;
        }
        leg_index += 1;
        Some((x, z))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::math::boundingbox::EntityDimensions;

    #[test]
    fn portal_teleport_position_x_axis() {
        let portal = PortalSearchResult {
            lower_corner: BlockPos::new(10, 64, 5),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let pos = portal.get_teleport_position();
        // Width is 2 along X, so center X is 10 + 1.0 = 11.0, Y is 64.0, Z is 5.5
        assert_eq!(pos, Vector3::new(11.0, 64.0, 5.5));
    }

    #[test]
    fn portal_teleport_position_z_axis() {
        let portal = PortalSearchResult {
            lower_corner: BlockPos::new(5, 64, 10),
            axis: HorizontalAxis::Z,
            width: 2,
            height: 3,
        };
        let pos = portal.get_teleport_position();
        // Width is 2 along Z, so center X is 5.5, Y is 64.0, Z is 10 + 1.0 = 11.0
        assert_eq!(pos, Vector3::new(5.5, 64.0, 11.0));
    }

    #[test]
    fn portal_relative_exit_position() {
        let src_portal = PortalSearchResult {
            lower_corner: BlockPos::new(100, 64, 200),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dest_portal = PortalSearchResult {
            lower_corner: BlockPos::new(12, 70, 25),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dimensions = EntityDimensions {
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
        };

        // Player is at the center of the source portal
        let player_pos = src_portal.get_teleport_position();
        let rel_pos = src_portal.entity_pos_in_portal(player_pos, &dimensions);
        let exit_pos = dest_portal.calculate_exit_position(rel_pos, &dimensions);

        // Should exit near the center of the destination portal
        assert!((exit_pos.x - 13.0).abs() < 0.01);
        assert!((exit_pos.y - 70.0).abs() < 0.01);
        assert!((exit_pos.z - 25.5).abs() < 0.01);
    }

    #[test]
    fn portal_cross_axis_x_to_z() {
        let src_portal = PortalSearchResult {
            lower_corner: BlockPos::new(100, 64, 200),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let dest_portal = PortalSearchResult {
            lower_corner: BlockPos::new(12, 70, 25),
            axis: HorizontalAxis::Z,
            width: 2,
            height: 3,
        };
        let dimensions = EntityDimensions {
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
        };

        // Player is at the center of the source X portal
        let player_pos = src_portal.get_teleport_position();
        let rel_pos = src_portal.entity_pos_in_portal(player_pos, &dimensions);
        let exit_pos = dest_portal.calculate_exit_position(rel_pos, &dimensions);

        // In Z portal: X is perpendicular (12 + 0.5 = 12.5), Z is along portal (25 + 1.0 = 26.0)
        assert!((exit_pos.x - 12.5).abs() < 0.01);
        assert!((exit_pos.y - 70.0).abs() < 0.01);
        assert!((exit_pos.z - 26.0).abs() < 0.01);
    }

    #[test]
    fn portal_yaw_rotation() {
        let x_portal = PortalSearchResult {
            lower_corner: BlockPos::new(0, 64, 0),
            axis: HorizontalAxis::X,
            width: 2,
            height: 3,
        };
        let z_portal = PortalSearchResult {
            lower_corner: BlockPos::new(0, 64, 0),
            axis: HorizontalAxis::Z,
            width: 2,
            height: 3,
        };

        // Same axis -> no rotation
        assert_eq!(
            x_portal.calculate_teleport_yaw(45.0, Some(HorizontalAxis::X)),
            45.0
        );
        assert_eq!(
            z_portal.calculate_teleport_yaw(45.0, Some(HorizontalAxis::Z)),
            45.0
        );

        // Cross axis -> 90 degree rotation
        assert_eq!(
            z_portal.calculate_teleport_yaw(45.0, Some(HorizontalAxis::X)),
            135.0
        );
        assert_eq!(
            x_portal.calculate_teleport_yaw(45.0, Some(HorizontalAxis::Z)),
            -45.0
        );
    }

    #[test]
    fn max_rectangle_prefers_the_largest_area() {
        assert_eq!(max_rectangle_location(&[1, 3, 2]), ((1, 2), 2));
        assert_eq!(max_rectangle_location(&[3, 1, 1, 1]), ((0, 3), 1));
    }
}
