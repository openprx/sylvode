//! Built-in region-aware composable space presets (`retail_store`, `solo_shop`, `factory_ops`,
//! `software_ai`, `blank_diy`).

use super::types::{ModuleKind, NodeKind, PresetKind};

/// Static blueprint for a single space node inside a preset tree.
#[derive(Debug, Clone, Copy)]
pub struct PresetSpaceSpec {
    pub slug: &'static str,
    pub name: &'static str,
    pub node_kind: NodeKind,
    pub icon: &'static str,
    pub modules: &'static [ModuleKind],
    pub children: &'static [Self],
}

/// Resolves a sensible default locale for a region when the caller did not pass `default_locale`.
#[must_use]
pub fn default_locale_for_region(region_code: &str) -> Option<&'static str> {
    match region_code {
        "cn" | "zh" | "zh-cn" => Some("zh-CN"),
        "tw" | "hk" => Some("zh-TW"),
        "jp" | "ja" => Some("ja-JP"),
        "kr" | "ko" => Some("ko-KR"),
        "de" => Some("de-DE"),
        "fr" => Some("fr-FR"),
        "eu" | "uk" | "gb" => Some("en-GB"),
        "us" | "na" => Some("en-US"),
        _ => None,
    }
}

const RETAIL_STORE_CHILDREN: &[PresetSpaceSpec] = &[
    PresetSpaceSpec {
        slug: "catalog-inventory",
        name: "Catalog & Inventory",
        node_kind: NodeKind::Space,
        icon: "package",
        modules: &[ModuleKind::Forms, ModuleKind::Flow],
        children: &[],
    },
    PresetSpaceSpec {
        slug: "orders-fulfillment",
        name: "Orders & Fulfillment",
        node_kind: NodeKind::Space,
        icon: "shopping-bag",
        modules: &[ModuleKind::Forms, ModuleKind::Board, ModuleKind::WorkItems],
        children: &[],
    },
    PresetSpaceSpec {
        slug: "store-operations",
        name: "Store Operations",
        node_kind: NodeKind::Region,
        icon: "map-pin",
        modules: &[ModuleKind::WorkItems, ModuleKind::Alerts, ModuleKind::Flow],
        children: &[],
    },
];

const RETAIL_STORE_TREE: &[PresetSpaceSpec] = &[PresetSpaceSpec {
    slug: "retail-store",
    name: "Retail Store",
    node_kind: NodeKind::Store,
    icon: "store",
    modules: &[ModuleKind::Site, ModuleKind::Forms, ModuleKind::Layout],
    children: RETAIL_STORE_CHILDREN,
}];

const SOLO_SHOP_TREE: &[PresetSpaceSpec] = &[PresetSpaceSpec {
    slug: "my-shop",
    name: "My Shop",
    node_kind: NodeKind::Store,
    icon: "shopping-cart",
    modules: &[
        ModuleKind::Site,
        ModuleKind::Forms,
        ModuleKind::WorkItems,
        ModuleKind::Flow,
    ],
    children: &[],
}];

const FACTORY_OPS_CHILDREN: &[PresetSpaceSpec] = &[
    PresetSpaceSpec {
        slug: "equipment-assets",
        name: "Equipment & Assets",
        node_kind: NodeKind::Asset,
        icon: "wrench",
        modules: &[ModuleKind::Forms, ModuleKind::Alerts, ModuleKind::Flow],
        children: &[],
    },
    PresetSpaceSpec {
        slug: "production-schedule",
        name: "Production Schedule",
        node_kind: NodeKind::Space,
        icon: "calendar",
        modules: &[ModuleKind::Board, ModuleKind::Sprints, ModuleKind::WorkItems],
        children: &[],
    },
    PresetSpaceSpec {
        slug: "quality-inspections",
        name: "Quality & Inspections",
        node_kind: NodeKind::Space,
        icon: "clipboard-check",
        modules: &[ModuleKind::Forms, ModuleKind::Governance, ModuleKind::Flow],
        children: &[],
    },
];

const FACTORY_OPS_TREE: &[PresetSpaceSpec] = &[PresetSpaceSpec {
    slug: "factory-operations",
    name: "Factory Operations",
    node_kind: NodeKind::AppSpace,
    icon: "factory",
    modules: &[ModuleKind::WorkItems, ModuleKind::Board, ModuleKind::Alerts],
    children: FACTORY_OPS_CHILDREN,
}];

const SOFTWARE_AI_CHILDREN: &[PresetSpaceSpec] = &[
    PresetSpaceSpec {
        slug: "architecture-specs",
        name: "Architecture & Specs",
        node_kind: NodeKind::Space,
        icon: "book-open",
        modules: &[ModuleKind::Flow, ModuleKind::Governance],
        children: &[],
    },
    PresetSpaceSpec {
        slug: "security-alerts",
        name: "Security & Alerts",
        node_kind: NodeKind::Space,
        icon: "shield-alert",
        modules: &[ModuleKind::Alerts, ModuleKind::WorkItems, ModuleKind::AiRunner],
        children: &[],
    },
];

const SOFTWARE_AI_TREE: &[PresetSpaceSpec] = &[PresetSpaceSpec {
    slug: "engineering",
    name: "Engineering",
    node_kind: NodeKind::AppSpace,
    icon: "code",
    modules: &[
        ModuleKind::WorkItems,
        ModuleKind::Board,
        ModuleKind::Sprints,
        ModuleKind::AiRunner,
        ModuleKind::Flow,
    ],
    children: SOFTWARE_AI_CHILDREN,
}];

const BLANK_DIY_TREE: &[PresetSpaceSpec] = &[PresetSpaceSpec {
    slug: "new-space",
    name: "New Space",
    node_kind: NodeKind::Space,
    icon: "sparkles",
    modules: &[],
    children: &[],
}];

/// Returns the root space specs for a built-in preset.
#[must_use]
pub const fn specs_for_preset(preset: PresetKind) -> &'static [PresetSpaceSpec] {
    match preset {
        PresetKind::RetailStore => RETAIL_STORE_TREE,
        PresetKind::SoloShop => SOLO_SHOP_TREE,
        PresetKind::FactoryOps => FACTORY_OPS_TREE,
        PresetKind::SoftwareAi => SOFTWARE_AI_TREE,
        PresetKind::BlankDiy => BLANK_DIY_TREE,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::spaces::types::{validate_icon, validate_name, validate_slug};

    fn check_tree(nodes: &[PresetSpaceSpec], depth: usize) {
        assert!(depth <= 16);
        for node in nodes {
            assert_ne!(node.node_kind, NodeKind::WorkspaceRoot);
            validate_slug(node.slug).unwrap();
            validate_name(node.name).unwrap();
            validate_icon(node.icon).unwrap();
            check_tree(node.children, depth + 1);
        }
    }

    #[test]
    fn every_builtin_preset_has_valid_specs() {
        for preset in [
            PresetKind::RetailStore,
            PresetKind::SoloShop,
            PresetKind::FactoryOps,
            PresetKind::SoftwareAi,
            PresetKind::BlankDiy,
        ] {
            let specs = specs_for_preset(preset);
            assert!(!specs.is_empty());
            check_tree(specs, 1);
        }
    }

    #[test]
    fn region_default_locales_are_reasonable() {
        assert_eq!(default_locale_for_region("cn"), Some("zh-CN"));
        assert_eq!(default_locale_for_region("us"), Some("en-US"));
        assert_eq!(default_locale_for_region("jp"), Some("ja-JP"));
        assert_eq!(default_locale_for_region("global"), None);
    }
}
