use crate::render_view::RenderViewMode;
use bevy::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderLayerKind {
    Terrain,
    Pathing,
    Placement,
    HeightMap,
    Creep,
    Energy,
    DebugOverlay,
    Minimap,
}

impl RenderLayerKind {
    pub const ALL: [RenderLayerKind; 8] = [
        RenderLayerKind::Terrain,
        RenderLayerKind::Pathing,
        RenderLayerKind::Placement,
        RenderLayerKind::HeightMap,
        RenderLayerKind::Creep,
        RenderLayerKind::Energy,
        RenderLayerKind::DebugOverlay,
        RenderLayerKind::Minimap,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RenderLayerKind::Terrain => "Terrain",
            RenderLayerKind::Pathing => "Pathing",
            RenderLayerKind::Placement => "Placement",
            RenderLayerKind::HeightMap => "Height Map",
            RenderLayerKind::Creep => "Creep",
            RenderLayerKind::Energy => "Energy",
            RenderLayerKind::DebugOverlay => "Debug Overlay",
            RenderLayerKind::Minimap => "Minimap",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LayerState {
    pub visible: bool,
}

#[derive(Resource, Debug, Clone)]
pub struct LayerRegistry {
    states: std::collections::HashMap<RenderLayerKind, LayerState>,
}

impl LayerRegistry {
    pub fn is_visible(&self, layer: RenderLayerKind) -> bool {
        self.states
            .get(&layer)
            .map(|state| state.visible)
            .unwrap_or(true)
    }

    pub fn set_visible(&mut self, layer: RenderLayerKind, visible: bool) {
        let entry = self
            .states
            .entry(layer)
            .or_insert(LayerState { visible: true });
        entry.visible = visible;
    }
}

impl Default for LayerRegistry {
    fn default() -> Self {
        let mut states = std::collections::HashMap::new();
        for layer in RenderLayerKind::ALL {
            states.insert(layer, LayerState { visible: true });
        }

        Self { states }
    }
}

#[derive(Component, Debug, Clone, Copy)]
pub struct RenderLayerMarker(pub RenderLayerKind);

#[derive(Component, Debug, Clone, Copy)]
pub struct ViewModeVisibility(pub RenderViewMode);

pub fn layer_visibility_system(
    registry: Res<LayerRegistry>,
    mut query: Query<(&RenderLayerMarker, &mut Visibility)>,
) {
    for (marker, mut visibility) in &mut query {
        *visibility = if registry.is_visible(marker.0) {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

pub fn view_mode_visibility_system(
    view_mode: Res<RenderViewMode>,
    mut queries: ParamSet<(
        Query<(&ViewModeVisibility, &mut Visibility)>,
        Query<(&ViewModeVisibility, &mut Visibility), Changed<ViewModeVisibility>>,
    )>,
) {
    if view_mode.is_changed() {
        for (view_marker, mut visibility) in &mut queries.p0() {
            *visibility = if view_marker.0 == *view_mode {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
        }
    } else {
        for (view_marker, mut visibility) in &mut queries.p1() {
            *visibility = if view_marker.0 == *view_mode {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newly_spawned_entities_follow_current_view_mode() {
        let mut app = App::new();
        app.insert_resource(RenderViewMode::ThreeD)
            .add_systems(Update, view_mode_visibility_system)
            .update();

        let entity = app
            .world_mut()
            .spawn((
                ViewModeVisibility(RenderViewMode::ThreeD),
                Visibility::Hidden,
            ))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<Visibility>(entity),
            Some(&Visibility::Inherited)
        );
    }
}
