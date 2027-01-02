//! Read-only projection for the published v4 schema.

use std::collections::BTreeMap;

use rusqlite::Connection;
use serde_json::{json, Value};

use super::{
    cooldown_json, evaluate_health, load_cooldowns, load_tier_order, CooldownRow, EffectiveResource,
};
use crate::{db, error::VlvError, model::ResourceFilterMode};

#[derive(Debug, Clone)]
struct ProviderRow {
    pub provider_id: String,
    pub disabled: bool,
    pub filter_mode: ResourceFilterMode,
    pub patterns: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
struct ResourceRow {
    pub resource_id: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub quota_group: Option<String>,
    pub tier: Option<String>,
    pub quota_class: Option<String>,
    pub capacity: u32,
    pub options: Value,
    pub updated_at: String,
}

struct LeaseRow {
    lease_id: String,
    resource_id: String,
    holder_node_id: String,
    holder_attempt: u64,
    acquired_by_node_id: String,
    acquired_at: String,
}

pub(super) struct LegacyPool {
    pub(super) tier_order: Vec<String>,
    providers: BTreeMap<String, ProviderRow>,
    resources: BTreeMap<String, ResourceRow>,
    cooldowns: Vec<CooldownRow>,
    roles: Vec<Value>,
    leases: Vec<LeaseRow>,
}

pub(super) fn load(conn: &Connection, run_id: &str) -> Result<LegacyPool, VlvError> {
    let tier_order = load_tier_order(conn, run_id)?;
    let mut providers = BTreeMap::new();
    for row in db::query(
        conn,
        "SELECT provider_id, disabled, filter_mode, patterns_json, updated_at
         FROM resource_providers WHERE run_id = ?1 ORDER BY provider_id",
        [run_id],
        |r| {
            let mode_str: String = r.get("filter_mode")?;
            let filter_mode = mode_str.parse::<ResourceFilterMode>().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(ProviderRow {
                provider_id: r.get("provider_id")?,
                disabled: r.get::<_, i64>("disabled")? != 0,
                filter_mode,
                patterns: db::json_column(r, "patterns_json")?,
                updated_at: r.get("updated_at")?,
            })
        },
    )? {
        providers.insert(row.provider_id.clone(), row);
    }

    let mut resources = BTreeMap::new();
    for row in db::query(
        conn,
        "SELECT resource_id, provider_id, model, quota_group, tier, quota_class, capacity, options_json, updated_at
         FROM resources WHERE run_id = ?1 ORDER BY resource_id",
        [run_id],
        |r| {
            Ok(ResourceRow {
                resource_id: r.get("resource_id")?,
                provider_id: r.get("provider_id")?,
                model: r.get("model")?,
                quota_group: r.get("quota_group")?,
                tier: r.get("tier")?,
                quota_class: r.get("quota_class")?,
                capacity: r.get("capacity")?,
                options: db::json_column(r, "options_json")?,
                updated_at: r.get("updated_at")?,
            })
        },
    )? {
        resources.insert(row.resource_id.clone(), row);
    }
    let roles = db::query(
        conn,
        "SELECT role_name, min_tier, prefer_json, recommended_effort, allow_scarce, on_exhausted, updated_at
         FROM resource_roles WHERE run_id = ?1 ORDER BY role_name",
        [run_id],
        |row| {
            let prefer: Vec<String> = db::json_column(row, "prefer_json")?;
            let groups: Vec<_> = prefer.into_iter().map(|entry| [entry]).collect();
            Ok(json!({
                "role_name": row.get::<_, String>("role_name")?,
                "min_tier": row.get::<_, Option<String>>("min_tier")?,
                "prefer": groups,
                "recommended_effort": row.get::<_, Option<String>>("recommended_effort")?,
                "allow_scarce": row.get::<_, bool>("allow_scarce")?,
                "effort_overrides": {},
                "on_exhausted": row.get::<_, String>("on_exhausted")?,
                "updated_at": row.get::<_, String>("updated_at")?,
            }))
        },
    )?;
    let leases = db::query(
        conn,
        "SELECT lease_id, resource_id, holder_node_id, holder_attempt, acquired_by_node_id, acquired_at
         FROM resource_leases WHERE run_id = ?1 ORDER BY rowid",
        [run_id],
        |r| {
            Ok(LeaseRow {
                lease_id: r.get("lease_id")?,
                resource_id: r.get("resource_id")?,
                holder_node_id: r.get("holder_node_id")?,
                holder_attempt: r.get("holder_attempt")?,
                acquired_by_node_id: r.get("acquired_by_node_id")?,
                acquired_at: r.get("acquired_at")?,
            })
        },
    )?;

    Ok(LegacyPool {
        tier_order,
        providers,
        resources,
        leases,
        roles,
        cooldowns: load_cooldowns(conn, run_id)?,
    })
}

fn resource_matches_scope(res: &ResourceRow, scope_type: &str, scope_id: &str) -> bool {
    match scope_type {
        "resource" => res.resource_id == scope_id,
        "quota_group" => res.quota_group.as_deref() == Some(scope_id),
        "provider" => res.provider_id.as_deref() == Some(scope_id),
        _ => unreachable!("v4 cooldown scope"),
    }
}

fn evaluate_resource<'a>(
    pool: &'a LegacyPool,
    res: &ResourceRow,
    now_ms: i64,
) -> EffectiveResource<'a> {
    let active_leases = pool
        .leases
        .iter()
        .filter(|l| l.resource_id == res.resource_id)
        .count();
    evaluate_health(
        res.capacity,
        active_leases,
        pool.cooldowns
            .iter()
            .filter(|cd| resource_matches_scope(res, &cd.scope_type, &cd.scope_id)),
        now_ms,
        |cd| {
            pool.leases.iter().any(|lease| {
                resource_matches_scope(
                    &pool.resources[&lease.resource_id],
                    &cd.scope_type,
                    &cd.scope_id,
                )
            })
        },
    )
}

fn provider_block_reason(pool: &LegacyPool, res: &ResourceRow) -> Option<&'static str> {
    let provider_id = res.provider_id.as_deref()?;
    let provider = pool.providers.get(provider_id)?;
    if provider.disabled {
        return Some("provider_disabled");
    }
    match provider.filter_mode {
        ResourceFilterMode::None => None,
        ResourceFilterMode::Allowlist => {
            let matched = res
                .model
                .as_deref()
                .is_some_and(|m| provider.patterns.iter().any(|p| super::glob_match(p, m)));
            if matched {
                None
            } else {
                Some("provider_allowlist")
            }
        }
        ResourceFilterMode::Denylist => {
            let matched = res
                .model
                .as_deref()
                .is_some_and(|m| provider.patterns.iter().any(|p| super::glob_match(p, m)));
            if matched {
                Some("provider_denylist")
            } else {
                None
            }
        }
    }
}

pub(super) fn resource_snapshot_json(
    pool: &LegacyPool,
    now_ms: i64,
    holder_filter: Option<&str>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for res in pool.resources.values() {
        let holders: Vec<Value> = pool
            .leases
            .iter()
            .filter(|l| l.resource_id == res.resource_id)
            .filter(|l| holder_filter.is_none_or(|h| l.holder_node_id == h))
            .map(|l| {
                json!({
                    "lease_id": l.lease_id,
                    "holder_node_id": l.holder_node_id,
                    "holder_attempt": l.holder_attempt,
                    "acquired_by_node_id": l.acquired_by_node_id,
                    "acquired_at": l.acquired_at,
                })
            })
            .collect();
        if holder_filter.is_some() && holders.is_empty() {
            continue;
        }
        let eff = evaluate_resource(pool, res, now_ms);
        let provider_block = provider_block_reason(pool, res);
        out.push(json!({
            "resource_id": res.resource_id,
            "provider_id": res.provider_id,
            "model": res.model,
            "model_id": res.model,
            "cost_factor": 1.0,
            "quota_group": res.quota_group,
            "tier": res.tier,
            "quota_class": res.quota_class,
            "options": res.options,
            "health": eff.health,
            "cooldown_until": eff.cooldown_until,
            "remaining_ms": eff.remaining_ms,
            "capacity": res.capacity,
            "effective_capacity": eff.effective_capacity,
            "active_leases": eff.active_leases,
            "available_slots": eff.available_slots,
            "provider_blocked": provider_block.is_some(),
            "provider_block_reason": provider_block,
            "holders": holders,
            "updated_at": res.updated_at,
        }));
    }
    out
}

impl LegacyPool {
    pub(super) fn status(
        &self,
        run_id: &str,
        run_active_nodes: usize,
        holder: Option<&str>,
        now_ms: i64,
    ) -> Value {
        let providers: Vec<_> = self
            .providers
            .values()
            .map(|p| {
                json!({
                    "provider_id": p.provider_id,
                    "disabled": p.disabled,
                    "filter_mode": p.filter_mode,
                    "patterns": p.patterns,
                    "updated_at": p.updated_at,
                })
            })
            .collect();
        let cooldowns: Vec<_> = self
            .cooldowns
            .iter()
            .map(|cd| cooldown_json(cd, now_ms))
            .collect();
        json!({
            "run_id": run_id,
            "run_active_nodes": run_active_nodes,
            "tier_order": self.tier_order,
            "quota_groups": {},
            "providers": providers,
            "resources": resource_snapshot_json(self, now_ms, holder),
            "cooldowns": cooldowns,
            "roles": self.roles,
        })
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.leases.len(), self.cooldowns.len())
    }
}
