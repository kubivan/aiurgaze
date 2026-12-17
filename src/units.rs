use bevy::ecs::system::SystemParam;
use bevy::mesh::{Mesh, Mesh3d};
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::controller::MapResource;
use crate::entity_system::EntitySystem;
use crate::map::{map_position_2d, map_position_3d};
use crate::render_layers::ViewModeVisibility;
use crate::render_view::RenderViewMode;
use bevy_health_bar3d::prelude::*;
use protobuf::reflect::ReflectFieldRef;
use protobuf::Message;
use sc2_proto::raw::{Alliance, Unit, UnitOrder_oneof_target};

/// === Resources ===

#[derive(Resource, Default)]
pub struct UnitRegistry {
    pub map: HashMap<u64, Entity>, // SC2 unit tag → Bevy entity
}

#[derive(Resource, Default)]
pub struct SelectedUnit {
    pub tag: Option<u64>,
}

#[derive(Resource, Debug, Clone)]
pub struct UnitCompositionVisibility {
    pub show_orders: bool,
}

#[derive(Resource, Default)]
pub struct Unit3dMaterialCache {
    card_materials: HashMap<(u32, bool), Handle<StandardMaterial>>,
    bar_background: Option<Handle<StandardMaterial>>,
    health_fill: Option<Handle<StandardMaterial>>,
    shield_fill: Option<Handle<StandardMaterial>>,
    build_fill: Option<Handle<StandardMaterial>>,
}

#[derive(SystemParam)]
pub struct Unit3dRenderAssets<'w> {
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    cache: ResMut<'w, Unit3dMaterialCache>,
}

#[derive(Component, Clone, Copy)]
enum Unit3dPart {
    Card,
    HealthBackground,
    HealthFill,
    ShieldBackground,
    ShieldFill,
    BuildBackground,
    BuildFill,
}

#[derive(Component)]
pub(crate) struct Unit3dBillboard {
    unit_entity: Entity,
    part: Unit3dPart,
    width: f32,
    height: f32,
}

impl Default for UnitCompositionVisibility {
    fn default() -> Self {
        Self { show_orders: true }
    }
}

/// === Components ===

#[derive(Component)]
pub struct UnitTag(pub u64);

#[derive(Component)]
pub struct UnitType(pub u32);

#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct UnitHealth {
    pub current: f32,
    pub max: f32,
}
impl Percentage for UnitHealth {
    fn value(&self) -> f32 {
        self.current / self.max
    }
}

#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct UnitShield {
    pub current: f32,
    pub max: f32,
}
impl Percentage for UnitShield {
    fn value(&self) -> f32 {
        if self.max <= 0.0 {
            0.0
        } else {
            self.current / self.max
        }
    }
}

#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct UnitBuildProgress(pub f32);
impl Percentage for UnitBuildProgress {
    fn value(&self) -> f32 {
        self.0
    }
}

#[derive(Component)]
pub struct UnitAlliance(pub i32); // 1=Self, 2=Ally, 3=Neutral, 4=Enemy

#[derive(Component, Clone)]
pub struct UnitProto(pub Unit);

#[derive(Component, Default)]
pub struct CurrentOrderAbility(pub Option<u32>);

#[derive(Component)]
pub(crate) struct ProductionIconVisuals {
    icon: Entity,
    progress_background: Entity,
    progress_fill: Entity,
}

/// === Unit handling logic ===
/// Resource to store unit tags seen in the current observation for cleanup phase
#[derive(Resource, Default)]
pub struct ObservationUnitTags {
    pub seen_tags: HashSet<u64>,
}

/// First phase: Clean up units that are no longer present
/// This runs BEFORE handle_observation to avoid race conditions
pub fn cleanup_dead_units(
    mut commands: Commands,
    mut registry: ResMut<UnitRegistry>,
    seen_tags: Res<ObservationUnitTags>,
) {
    if seen_tags.seen_tags.is_empty() {
        return; // No observation processed yet
    }

    let to_remove: Vec<u64> = registry
        .map
        .keys()
        .filter(|tag| !seen_tags.seen_tags.contains(tag))
        .cloned()
        .collect();

    for tag in to_remove {
        if let Some(entity) = registry.map.remove(&tag) {
            commands.entity(entity).despawn();
        }
    }
}

/// Update visible units from a raw SC2 observation.
pub fn apply_observation_units(
    commands: &mut Commands,
    asset_server: &Res<AssetServer>,
    registry: &mut ResMut<UnitRegistry>,
    entity_system: &Res<EntitySystem>,
    units: &[Unit],
    unit_query: Query<(Option<&UnitBuildProgress>, Option<&ProductionIconVisuals>)>,
    seen_tags: &mut ResMut<ObservationUnitTags>,
    map_size: Option<(f32, f32)>,
    visual_assets: &mut Unit3dRenderAssets,
) {
    // NOTE: Do not clear `seen_tags` here.
    // It is cleared once per response_controller_system frame and then
    // accumulated across all player snapshots (e.g. VisionMode::All
    // can receive multiple player observations in the same frame).
    // Clearing here causes later observations to drop entities from
    // earlier observations, leading to despawn races with deferred
    // bar-spawn commands.

    // Skip unit processing if map size not yet available
    let Some(map_size) = map_size else {
        return;
    };

    for unit in units {
        let tag = unit.tag.unwrap_or_default();
        seen_tags.seen_tags.insert(tag);
        let (x, y) = unit
            .pos
            .as_ref()
            .map_or((0.0, 0.0), |position| (position.get_x(), position.get_y()));
        let health = unit.health.unwrap_or(1.0);
        let max_health = unit.health_max.unwrap_or(1.0);
        let shield = unit.shield.unwrap_or_default();
        let max_shield = unit.shield_max.unwrap_or_default();
        let build_progress = unit.build_progress.unwrap_or_default();
        let unit_type = unit.unit_type.unwrap_or_default();
        let tile_size = entity_system.map_config.tile_size;
        let world_position = map_position_2d(x, y, map_size, tile_size);

        let unit_radius = unit.radius.unwrap_or(1.0);

        let first_order_ability = unit.orders.first().and_then(|order| order.ability_id);
        let production = unit.orders.first().and_then(|order| {
            let ability_id = order.ability_id?;
            let unit_type = entity_system.get_produced_unit(ability_id)?;
            let progress = order
                .progress
                .filter(|progress| progress.is_finite())
                .unwrap_or_default()
                .clamp(0.0, 1.0);
            Some((unit_type, progress))
        });
        let render_z = render_z_for_alliance(unit.alliance);

        //Apply reddish tint for enemy units
        let sprite_color = match unit.alliance {
            Some(Alliance::Enemy) => Color::srgb(1.0, 0.5, 0.5),
            _ => Color::WHITE,
        };

        // Get display info from an entity system
        // Use custom tile size if specified in config, otherwise use unit radius
        let size = if let Some(custom_size) = entity_system.get_custom_tile_size(unit_type) {
            Vec2::new(custom_size[0] * tile_size, custom_size[1] * tile_size)
        } else {
            Vec2::splat(unit_radius * 2.0 * tile_size)
        };
        let image_handle = entity_system.get_icon_handle(unit_type, asset_server);

        if let Some(&entity) = registry.map.get(&tag) {
            commands.entity(entity).insert((
                Transform::from_xyz(world_position.x, world_position.y, render_z),
                UnitHealth {
                    current: health,
                    max: max_health,
                },
                UnitShield {
                    current: shield,
                    max: max_shield,
                },
                UnitProto(unit.clone()),
                CurrentOrderAbility(first_order_ability),
            ));

            commands.entity(entity).insert(BarSettings::<UnitHealth> {
                offset: -size.y / 2.,
                height: BarHeight::Static(1.),
                width: size.x,
                ..default()
            });

            if max_shield > 0.0 {
                commands.entity(entity).insert(BarSettings::<UnitShield> {
                    offset: -size.y / 2. - 2.0,
                    height: BarHeight::Static(1.),
                    width: size.x,
                    ..default()
                });
            }

            // Prevent flickering: only insert/remove build progress bar if needed
            let has_build_progress = unit_query
                .get(entity)
                .is_ok_and(|(build_progress, _)| build_progress.is_some());
            if build_progress < 1.0 {
                commands
                    .entity(entity)
                    .insert(UnitBuildProgress(build_progress));
            } else if has_build_progress {
                commands
                    .entity(entity)
                    .remove::<BarSettings<UnitBuildProgress>>();
                commands.entity(entity).remove::<UnitBuildProgress>();
            }

            update_production_icon(
                commands,
                asset_server,
                entity_system,
                entity,
                unit_query
                    .get(entity)
                    .ok()
                    .and_then(|(_, visuals)| visuals),
                production,
                size,
                tile_size,
            );
        } else {
            // Spawn new sprite based on config (without text label)
            // Inside the else block for spawning new units
            let entity = commands
                .spawn((
                    Sprite {
                        image: image_handle.clone(),
                        custom_size: Some(size),
                        color: sprite_color,
                        ..default()
                    },
                    Transform::from_xyz(world_position.x, world_position.y, render_z),
                    UnitTag(tag),
                    UnitType(unit_type),
                    UnitHealth {
                        current: health,
                        max: max_health,
                    },
                    BarSettings::<UnitHealth> {
                        offset: -size.y / 2.,
                        height: BarHeight::Static(1.),
                        width: size.x,
                        ..default()
                    },
                    UnitProto(unit.clone()),
                    CurrentOrderAbility(first_order_ability),
                ))
                .id();

            update_production_icon(
                commands,
                asset_server,
                entity_system,
                entity,
                None,
                production,
                size,
                tile_size,
            );

            // Conditionally add shield bar
            if max_shield > 0.0 {
                commands.entity(entity).insert((
                    UnitShield {
                        current: shield,
                        max: max_shield,
                    },
                    BarSettings::<UnitShield> {
                        offset: -size.y / 2. - 2.0,
                        height: BarHeight::Static(1.),
                        width: size.x,
                        ..default()
                    },
                ));
            }

            // Conditionally add build progress bar
            if build_progress < 1.0 {
                commands.entity(entity).insert((
                    UnitBuildProgress(build_progress),
                    BarSettings::<UnitBuildProgress> {
                        offset: -size.y / 2. - 4.0,
                        height: BarHeight::Static(1.),
                        width: size.x,
                        ..default()
                    },
                ));
            }

            spawn_unit_3d_visuals(
                commands,
                visual_assets,
                entity,
                unit_type,
                matches!(unit.alliance, Some(Alliance::Enemy)),
                sprite_color,
                image_handle,
                size,
            );
            registry.map.insert(tag, entity);
        }
    }
}

fn update_production_icon(
    commands: &mut Commands,
    asset_server: &Res<AssetServer>,
    entity_system: &Res<EntitySystem>,
    producer: Entity,
    visuals: Option<&ProductionIconVisuals>,
    production: Option<(u32, f32)>,
    producer_size: Vec2,
    tile_size: f32,
) {
    let Some((unit_type, progress)) = production else {
        if let Some(visuals) = visuals {
            for child in [
                visuals.icon,
                visuals.progress_background,
                visuals.progress_fill,
            ] {
                commands.entity(child).insert(Visibility::Hidden);
            }
        }
        return;
    };

    let icon_size = tile_size.min(producer_size.x).min(producer_size.y);
    let bar_size = Vec2::new(icon_size, (icon_size * 0.1).max(1.0));
    let bar_offset = Vec2::new(0.0, -icon_size * 0.42);
    let fill_width = bar_size.x * progress;
    let fill_offset_x = -(bar_size.x - fill_width) / 2.0;
    let icon_sprite = Sprite {
        image: entity_system.get_icon_handle(unit_type, asset_server),
        custom_size: Some(Vec2::splat(icon_size)),
        ..default()
    };
    let icon_transform = Transform::from_xyz(0.0, 0.0, 1.0);
    let background_sprite = Sprite {
        color: Color::srgb(0.08, 0.09, 0.1),
        custom_size: Some(bar_size),
        ..default()
    };
    let background_transform = Transform::from_xyz(bar_offset.x, bar_offset.y, 1.1);
    let fill_sprite = Sprite {
        color: Color::srgb(0.25, 0.9, 0.35),
        custom_size: Some(Vec2::new(fill_width, bar_size.y)),
        ..default()
    };
    let fill_transform =
        Transform::from_xyz(bar_offset.x + fill_offset_x, bar_offset.y, 1.2);

    if let Some(visuals) = visuals {
        commands.entity(visuals.icon).insert((
            icon_sprite,
            icon_transform,
            Visibility::Inherited,
        ));
        commands.entity(visuals.progress_background).insert((
            background_sprite,
            background_transform,
            Visibility::Inherited,
        ));
        commands.entity(visuals.progress_fill).insert((
            fill_sprite,
            fill_transform,
            if progress > 0.0 {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            },
        ));
    } else {
        let view_mode = ViewModeVisibility(RenderViewMode::TwoD);
        let icon = commands
            .spawn((
                icon_sprite,
                icon_transform,
                Visibility::Inherited,
                view_mode,
                ChildOf(producer),
            ))
            .id();
        let progress_background = commands
            .spawn((
                background_sprite,
                background_transform,
                Visibility::Inherited,
                view_mode,
                ChildOf(producer),
            ))
            .id();
        let progress_fill = commands
            .spawn((
                fill_sprite,
                fill_transform,
                if progress > 0.0 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                },
                view_mode,
                ChildOf(producer),
            ))
            .id();
        commands.entity(producer).insert(ProductionIconVisuals {
            icon,
            progress_background,
            progress_fill,
        });
    }
}

fn render_z_for_alliance(alliance: Option<Alliance>) -> f32 {
    if matches!(alliance, Some(Alliance::Neutral)) {
        0.5
    } else {
        1.0
    }
}

fn spawn_unit_3d_visuals(
    commands: &mut Commands,
    visual_assets: &mut Unit3dRenderAssets,
    unit_entity: Entity,
    unit_type: u32,
    is_enemy: bool,
    sprite_color: Color,
    image_handle: Handle<Image>,
    size: Vec2,
) {
    let card_material = if let Some(handle) = visual_assets
        .cache
        .card_materials
        .get(&(unit_type, is_enemy))
    {
        handle.clone()
    } else {
        let handle = visual_assets.materials.add(StandardMaterial {
            base_color: sprite_color,
            base_color_texture: Some(image_handle),
            alpha_mode: AlphaMode::Blend,
            cull_mode: None,
            unlit: true,
            ..default()
        });
        visual_assets
            .cache
            .card_materials
            .insert((unit_type, is_enemy), handle.clone());
        handle
    };

    if visual_assets.cache.bar_background.is_none() {
        visual_assets.cache.bar_background = Some(
            visual_assets
                .materials
                .add(bar_material(Color::srgba(0.04, 0.05, 0.06, 0.95))),
        );
        visual_assets.cache.health_fill = Some(
            visual_assets
                .materials
                .add(bar_material(Color::srgb(0.18, 0.85, 0.28))),
        );
        visual_assets.cache.shield_fill = Some(
            visual_assets
                .materials
                .add(bar_material(Color::srgb(0.2, 0.55, 1.0))),
        );
        visual_assets.cache.build_fill = Some(
            visual_assets
                .materials
                .add(bar_material(Color::srgb(1.0, 0.82, 0.12))),
        );
    }

    let card_mesh = visual_assets.meshes.add(Rectangle::new(size.x, size.y));
    spawn_unit_3d_part(
        commands,
        unit_entity,
        card_mesh,
        card_material,
        Unit3dPart::Card,
        size,
    );

    let bar_mesh = visual_assets.meshes.add(Rectangle::new(size.x, 1.5));
    let background = visual_assets.cache.bar_background.as_ref().unwrap().clone();
    let health_fill = visual_assets.cache.health_fill.as_ref().unwrap().clone();
    let shield_fill = visual_assets.cache.shield_fill.as_ref().unwrap().clone();
    let build_fill = visual_assets.cache.build_fill.as_ref().unwrap().clone();
    for (background_part, fill_part, fill_material) in [
        (
            Unit3dPart::HealthBackground,
            Unit3dPart::HealthFill,
            health_fill,
        ),
        (
            Unit3dPart::ShieldBackground,
            Unit3dPart::ShieldFill,
            shield_fill,
        ),
        (
            Unit3dPart::BuildBackground,
            Unit3dPart::BuildFill,
            build_fill,
        ),
    ] {
        spawn_unit_3d_part(
            commands,
            unit_entity,
            bar_mesh.clone(),
            background.clone(),
            background_part,
            size,
        );
        spawn_unit_3d_part(
            commands,
            unit_entity,
            bar_mesh.clone(),
            fill_material,
            fill_part,
            size,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::render_z_for_alliance;
    use sc2_proto::raw::Alliance;

    #[test]
    fn neutral_map_objects_render_between_tiles_and_units() {
        assert!(render_z_for_alliance(Some(Alliance::Neutral)) > 0.0);
        assert!(render_z_for_alliance(Some(Alliance::Neutral)) < 1.0);
        assert_eq!(render_z_for_alliance(Some(Alliance::Enemy)), 1.0);
        assert_eq!(render_z_for_alliance(None), 1.0);
    }
}

fn bar_material(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        unlit: true,
        ..default()
    }
}

fn spawn_unit_3d_part(
    commands: &mut Commands,
    unit_entity: Entity,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    part: Unit3dPart,
    size: Vec2,
) {
    commands.spawn((
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::IDENTITY,
        Visibility::Hidden,
        ViewModeVisibility(RenderViewMode::ThreeD),
        Unit3dBillboard {
            unit_entity,
            part,
            width: size.x,
            height: size.y,
        },
        ChildOf(unit_entity),
    ));
}

pub fn update_unit_3d_billboards(
    camera_query: Query<&GlobalTransform, (With<Camera3d>, Without<Unit3dBillboard>)>,
    unit_query: Query<
        (
            &Transform,
            &UnitProto,
            &UnitHealth,
            Option<&UnitShield>,
            Option<&UnitBuildProgress>,
        ),
        Without<Unit3dBillboard>,
    >,
    mut billboard_query: Query<(&mut Transform, &Unit3dBillboard)>,
    entity_system: Res<EntitySystem>,
) {
    let Ok(camera_transform) = camera_query.single() else {
        return;
    };
    let camera_rotation = camera_transform.to_scale_rotation_translation().1;
    let tile_size = entity_system.map_config.tile_size;

    for (mut transform, billboard) in &mut billboard_query {
        let Ok((unit_transform, proto, health, shield, build_progress)) =
            unit_query.get(billboard.unit_entity)
        else {
            continue;
        };
        let elevation = proto.0.get_pos().get_z() * tile_size;
        let bar_y = elevation + billboard.height / 2.0;
        let (height_offset, fill_ratio, enabled) = match billboard.part {
            Unit3dPart::Card => (0.0, 1.0, true),
            Unit3dPart::HealthBackground => (2.0, 1.0, true),
            Unit3dPart::HealthFill => (2.0, health.current / health.max.max(1.0), true),
            Unit3dPart::ShieldBackground => (4.0, 1.0, shield.is_some()),
            Unit3dPart::ShieldFill => (
                4.0,
                shield.map_or(0.0, |value| value.current / value.max.max(1.0)),
                shield.is_some(),
            ),
            Unit3dPart::BuildBackground => (6.0, 1.0, build_progress.is_some()),
            Unit3dPart::BuildFill => (
                6.0,
                build_progress.map_or(0.0, |value| value.0),
                build_progress.is_some(),
            ),
        };
        let is_fill = matches!(
            billboard.part,
            Unit3dPart::HealthFill | Unit3dPart::ShieldFill | Unit3dPart::BuildFill
        );
        let is_card = matches!(billboard.part, Unit3dPart::Card);
        let active_ratio = fill_ratio.clamp(0.0, 1.0);
        let part_y = if is_card {
            elevation
        } else {
            bar_y + height_offset
        };
        let part_y = if is_card {
            part_y + billboard.height / 2.0
        } else {
            part_y
        };

        transform.translation = Vec3::new(
            if is_fill {
                -billboard.width * (1.0 - active_ratio) / 2.0
            } else {
                0.0
            },
            part_y - unit_transform.translation.y,
            unit_transform.translation.y - unit_transform.translation.z,
        );
        transform.rotation = camera_rotation;
        transform.scale = Vec3::new(
            if is_fill { active_ratio } else { 1.0 },
            if enabled { 1.0 } else { 0.0 },
            1.0,
        );
    }
}

pub fn unit_selection_2d(
    windows: Query<&Window>,
    camera_query: Query<(&Camera, &GlobalTransform), With<Camera2d>>,
    unit_query: Query<(Entity, &Transform, &UnitTag)>,
    mouse_button_input: Res<ButtonInput<MouseButton>>,
    mut selected: ResMut<SelectedUnit>,
    entity_system: Res<EntitySystem>,
) {
    if !mouse_button_input.just_pressed(MouseButton::Left) {
        return;
    }

    let window = windows.single().unwrap();
    let Ok((camera, camera_transform)) = camera_query.single() else {
        return;
    };

    let Some(cursor_pos) = window.cursor_position() else {
        return;
    };

    let Ok(world_pos) = camera.viewport_to_world(camera_transform, cursor_pos) else {
        return;
    };
    let world_pos = world_pos.origin.truncate();
    for (_entity, transform, tag) in &unit_query {
        let unit_pos = transform.translation.truncate();
        if unit_pos.distance(world_pos) < entity_system.map_config.tile_size {
            selected.tag = Some(tag.0);
            break;
        }
    }
}

pub fn unit_selection_3d(
    windows: Query<&Window>,
    camera_query: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    unit_query: Query<(&UnitTag, &UnitProto)>,
    mouse_button_input: Res<ButtonInput<MouseButton>>,
    mut selected: ResMut<SelectedUnit>,
    entity_system: Res<EntitySystem>,
    map_resource: Option<Res<MapResource>>,
) {
    if !mouse_button_input.just_pressed(MouseButton::Left) {
        return;
    }

    let Ok((camera, camera_transform)) = camera_query.single() else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor_pos) = window.cursor_position() else {
        return;
    };
    let Some(map_resource) = map_resource else {
        return;
    };
    let map_size = map_resource.static_layers.get_dimensions();
    let tile_size = entity_system.map_config.tile_size;

    for (tag, proto) in &unit_query {
        let position = proto.0.get_pos();
        let world_position = map_position_3d(
            position.get_x(),
            position.get_y(),
            position.get_z(),
            map_size,
            tile_size,
        );
        let Ok(screen_position) = camera.world_to_viewport(camera_transform, world_position) else {
            continue;
        };
        let radius = proto.0.radius.unwrap_or(1.0) * tile_size;
        let projected_radius = camera
            .world_to_viewport(camera_transform, world_position + Vec3::X * radius)
            .map_or(14.0, |edge| edge.distance(screen_position));
        if cursor_pos.distance(screen_position) <= projected_radius.max(14.0) {
            selected.tag = Some(tag.0);
            break;
        }
    }
}

pub fn draw_unit_orders_2d(
    mut gizmos: Gizmos,
    unit_query: Query<(&Transform, &UnitProto)>,
    registry: Res<UnitRegistry>,
    entity_system: Res<EntitySystem>,
    unit_visibility: Res<UnitCompositionVisibility>,
    map_resource: Option<Res<MapResource>>,
) {
    if !unit_visibility.show_orders {
        return;
    }

    let tile_size = entity_system.map_config.tile_size;
    let Some(map_resource) = map_resource else {
        return;
    };
    let map_size = map_resource.static_layers.get_dimensions();

    for (transform, unit) in unit_query
        .iter()
        .filter(|(_, unit)| !unit.0.orders.is_empty())
    {
        let order = &unit.0.orders[0];
        let start_pos = Vec2::new(transform.translation.x, transform.translation.y);

        match order.target.as_ref() {
            Some(UnitOrder_oneof_target::target_world_space_pos(point)) => {
                // Target is a position
                let end_pos = map_position_2d(
                    point.get_x(),
                    point.get_y(),
                    (map_size.0 as f32, map_size.1 as f32),
                    tile_size,
                );

                // Draw dashed line to position target
                draw_dashed_line(
                    &mut gizmos,
                    start_pos,
                    end_pos,
                    Color::srgba(0.8, 0.8, 0.2, 0.6),
                );

                // Draw small circle at target position
                gizmos.circle_2d(end_pos, 4.0, Color::srgba(1.0, 1.0, 0.3, 0.7));
            }
            Some(UnitOrder_oneof_target::target_unit_tag(target_tag)) => {
                // Target is another unit
                let Some(&target_entity) = registry.map.get(&target_tag) else {
                    continue;
                };

                let Ok((target_transform, _)) = unit_query.get(target_entity) else {
                    continue;
                };

                let end_pos = Vec2::new(
                    target_transform.translation.x,
                    target_transform.translation.y,
                );

                // Draw solid line to unit target
                gizmos.line_2d(start_pos, end_pos, Color::srgba(0.2, 0.8, 0.8, 0.7));

                // Draw a small arrow head
                draw_arrow_head(
                    &mut gizmos,
                    start_pos,
                    end_pos,
                    Color::srgba(0.2, 0.8, 0.8, 0.7),
                );
            }
            _ => continue,
        }
    }
}

pub fn draw_unit_orders_3d(
    mut gizmos: Gizmos,
    unit_query: Query<&UnitProto>,
    registry: Res<UnitRegistry>,
    entity_system: Res<EntitySystem>,
    unit_visibility: Res<UnitCompositionVisibility>,
    map_resource: Option<Res<MapResource>>,
) {
    if !unit_visibility.show_orders {
        return;
    }
    let Some(map_resource) = map_resource else {
        return;
    };
    let map_size = map_resource.static_layers.get_dimensions();
    let tile_size = entity_system.map_config.tile_size;
    for unit in unit_query.iter().filter(|unit| !unit.0.orders.is_empty()) {
        let position = unit.0.get_pos();
        let start = map_position_3d(
            position.get_x(),
            position.get_y(),
            position.get_z(),
            map_size,
            tile_size,
        );
        let order = &unit.0.orders[0];
        match order.target.as_ref() {
            Some(UnitOrder_oneof_target::target_world_space_pos(point)) => {
                let end = map_position_3d(
                    point.get_x(),
                    point.get_y(),
                    point.get_z(),
                    map_size,
                    tile_size,
                );
                gizmos.line(start, end, Color::srgba(0.8, 0.8, 0.2, 0.8));
                gizmos.line(
                    end - Vec3::X * 3.0,
                    end + Vec3::X * 3.0,
                    Color::srgba(1.0, 1.0, 0.3, 0.9),
                );
            }
            Some(UnitOrder_oneof_target::target_unit_tag(target_tag)) => {
                let Some(&target_entity) = registry.map.get(target_tag) else {
                    continue;
                };
                let Ok(target_unit) = unit_query.get(target_entity) else {
                    continue;
                };
                let target_position = target_unit.0.get_pos();
                let end = map_position_3d(
                    target_position.get_x(),
                    target_position.get_y(),
                    target_position.get_z(),
                    map_size,
                    tile_size,
                );
                gizmos.line(start, end, Color::srgba(0.2, 0.8, 0.8, 0.8));
            }
            _ => {}
        }
    }
}

/// Helper function to draw a dashed line
fn draw_dashed_line(gizmos: &mut Gizmos, start: Vec2, end: Vec2, color: Color) {
    let direction = end - start;
    let distance = direction.length();
    let normalized = direction.normalize_or_zero();

    let dash_length = 8.0;
    let gap_length = 4.0;
    let segment_length = dash_length + gap_length;

    let mut current_distance = 0.0;

    while current_distance < distance {
        let segment_start = start + normalized * current_distance;
        let segment_end_distance = (current_distance + dash_length).min(distance);
        let segment_end = start + normalized * segment_end_distance;

        gizmos.line_2d(segment_start, segment_end, color);

        current_distance += segment_length;
    }
}

/// Helper function to draw an arrow head at the end of a line
fn draw_arrow_head(gizmos: &mut Gizmos, start: Vec2, end: Vec2, color: Color) {
    let direction = (end - start).normalize_or_zero();
    let arrow_size = 8.0;
    let arrow_angle = std::f32::consts::PI / 6.0; // 30 degrees

    // Calculate arrow head points
    let perpendicular = Vec2::new(-direction.y, direction.x);

    let left_point = end - direction * arrow_size + perpendicular * arrow_size * arrow_angle.sin();
    let right_point = end - direction * arrow_size - perpendicular * arrow_size * arrow_angle.sin();

    gizmos.line_2d(end, left_point, color);
    gizmos.line_2d(end, right_point, color);
}

/// Format protobuf fields only when the selected-unit inspector is visible.
pub(crate) fn unit_display_fields(unit: &Unit) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for field in unit.descriptor().fields() {
        match field.get_reflect(unit) {
            ReflectFieldRef::Optional(value) if field.has_field(unit) => {
                if let Some(value) = value {
                    result.push((field.name().to_owned(), format!("{value:?}")));
                }
            }
            ReflectFieldRef::Repeated(values) if values.len() > 0 => {
                let values = (0..values.len())
                    .map(|index| format!("{:?}", values.get(index).as_ref()))
                    .collect::<Vec<_>>()
                    .join(", ");
                result.push((field.name().to_owned(), format!("[{values}]")));
            }
            _ => {}
        }
    }
    result
}
