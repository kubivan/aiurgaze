use crate::app_settings::{get_data_dir, MapConfig};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Resource that holds all entity data and pre-loaded assets
#[derive(Resource)]
pub struct EntitySystem {
    /// Map configuration (style, colors, etc.) from entities.toml [map] section
    pub map_config: MapConfig,
    /// Pre-loaded icon handles by unit type
    pub icon_handles: HashMap<u32, Handle<Image>>,
    /// Display configuration by unit ID (from entities.toml)
    pub display_config: HashMap<u32, EntityDisplayInfo>,
    /// Produced unit type by SC2 ability ID (from data/data.json)
    production_by_ability: HashMap<u32, u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct EntityDisplayInfo {
    pub name: Option<String>,
    pub icon: Option<String>,
    #[serde(default)]
    pub tile_size: Option<[f32; 2]>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct TomlEntity {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub tile_size: Option<[f32; 2]>,
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct EntitiesConfig {
    #[serde(default)]
    pub map: Option<MapConfig>,
    #[serde(default)]
    pub entity: Vec<TomlEntity>,
}

impl EntitySystem {
    /// Load entity display settings and icons from entities.toml.
    pub fn load(asset_server: &AssetServer) -> Self {
        info!("Loading EntitySystem...");

        let data_dir = get_data_dir();
        let data_path = data_dir.join("data.json");
        let data_content = std::fs::read_to_string(&data_path)
            .unwrap_or_else(|_| panic!("Failed to read {:?}", data_path));
        let game_data: serde_json::Value =
            serde_json::from_str(&data_content).expect("Failed to parse data.json");
        let production_by_ability = production_ability_map(&game_data)
            .expect("Failed to load production mappings from data.json");

        // Display configuration by unit ID (from entities.toml)
        let mut map_config = MapConfig::default();
        let mut display_config: HashMap<u32, EntityDisplayInfo> = HashMap::new();

        let entities_path = data_dir.join("entities.toml");
        let toml_content = std::fs::read_to_string(&entities_path)
            .unwrap_or_else(|_| panic!("Failed to read {:?}", entities_path));
        let config = toml::de::from_str::<EntitiesConfig>(&toml_content)
            .expect("Failed to parse entities.toml");

        // Load map config from [map] section
        if let Some(map) = config.map {
            map_config = map;
        }

        for entity in config.entity {
            let info = EntityDisplayInfo {
                name: Some(entity.name.clone()),
                icon: entity.icon,
                tile_size: entity.tile_size,
            };
            display_config.insert(entity.id, info);
        }
        info!(
            "Loaded {} entities from entities.toml",
            display_config.len()
        );

        // Pre-load icons
        let mut icon_handles = HashMap::new();
        for (id, info) in &display_config {
            let handle = if let Some(icon_path) = &info.icon {
                asset_server.load(icon_path.clone())
            } else {
                info!("No icon for unit {}. Using default icon.", id);
                asset_server.load("units/default.png")
            };
            icon_handles.insert(*id, handle);
        }
        info!("Pre-loaded {} icon handles", icon_handles.len());

        Self {
            map_config,
            icon_handles,
            display_config,
            production_by_ability,
        }
    }

    /// Get the unit type produced by an SC2 ability, if it is a production ability.
    pub fn get_produced_unit(&self, ability_id: u32) -> Option<u32> {
        self.production_by_ability.get(&ability_id).copied()
    }

    /// Get pre-loaded icon handle for a unit type
    pub fn get_icon_handle(&self, unit_id: u32, asset_server: &AssetServer) -> Handle<Image> {
        if let Some(handle) = self.icon_handles.get(&unit_id) {
            return handle.clone();
        }

        // Use units/default.png as the fallback default icon
        asset_server.load("units/default.png")
    }

    /// Get a custom tile size for a unit type [width, height], if specified in config
    pub fn get_custom_tile_size(&self, unit_id: u32) -> Option<[f32; 2]> {
        self.display_config
            .get(&unit_id)
            .and_then(|info| info.tile_size)
    }
}

fn production_ability_map(data: &serde_json::Value) -> Result<HashMap<u32, u32>, &'static str> {
    let abilities = data
        .get("Ability")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing Ability array")?;

    Ok(abilities
        .iter()
        .filter_map(|ability| {
            let ability_id = ability.get("id")?.as_u64()? as u32;
            let produced_unit = ability
                .get("target")?
                .as_object()?
                .values()
                .find_map(|target| target.get("produces")?.as_u64())?
                as u32;
            Some((ability_id, produced_unit))
        })
        .collect())
}

/// Startup system to initialize EntitySystem
pub fn setup_entity_system(mut commands: Commands, asset_server: Res<AssetServer>) {
    let entity_system = EntitySystem::load(&asset_server);
    commands.insert_resource(entity_system);
}

#[cfg(test)]
mod tests {
    use super::production_ability_map;

    #[test]
    fn maps_production_abilities_to_their_output_units() {
        let data = serde_json::json!({
            "Ability": [
                {"id": 560, "target": {"Train": {"produces": 48}}},
                {"id": 417, "target": {"Morph": {"produces": 36}}},
                {"id": 195, "target": "PointOrUnit"},
                {"id": 999, "target": {"Research": {"upgrade": 1}}}
            ]
        });

        let mappings = production_ability_map(&data).unwrap();

        assert_eq!(mappings.get(&560), Some(&48));
        assert_eq!(mappings.get(&417), Some(&36));
        assert!(!mappings.contains_key(&195));
        assert!(!mappings.contains_key(&999));
    }
}
