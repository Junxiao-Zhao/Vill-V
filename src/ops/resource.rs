use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
    time::{Duration, Instant},
};

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};

use super::{check_run_scope, output, read_json, required_text};
use crate::{
    db,
    error::{RuleCode, VlvError},
    guardrail::{authorize_write, require_status, WriteAction},
    model::{
        CooldownScope, NodeStatus, OnExhausted, QuotaGroupInput, ResourceAcquireArgs,
        ResourceCooldownArgs, ResourceFilterMode, ResourceHealth, ResourcePolicyInput,
        ResourceRecoverArgs, ResourceReleaseArgs, ResourceSelectArgs, ResourceSetArgs,
        ResourceStatusArgs,
    },
    protocol::{format_command, CommandOutput},
};

pub const DEFAULT_TIER_ORDER: &[&str] = &["light", "standard", "strong"];
const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone)]
pub(crate) struct ProviderRow {
    pub provider_id: String,
    pub disabled: bool,
    pub filter_mode: ResourceFilterMode,
    pub patterns: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ResourceRow {
    pub resource_id: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// Logical model ID: the declared model_id, defaulting to model.
    pub model_id: Option<String>,
    pub cost_factor: f64,
    pub quota_group: Option<String>,
    pub tier: Option<String>,
    pub quota_class: Option<String>,
    pub capacity: u32,
    pub role_filter_mode: ResourceFilterMode,
    pub role_patterns: Vec<String>,
    pub options: Value,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CooldownRow {
    pub scope_type: String,
    pub scope_id: String,
    pub health_state: String,
    pub cooldown_until: String,
    pub cooldown_until_ms: i64,
    pub reason: String,
    pub evidence: Option<String>,
    pub actor_node_id: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub(crate) struct RoleRow {
    pub role_name: String,
    pub min_tier: Option<String>,
    pub prefer: Vec<Vec<String>>,
    pub recommended_effort: Option<String>,
    pub allow_scarce: bool,
    pub effort_overrides: BTreeMap<String, String>,
    pub on_exhausted: OnExhausted,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub(crate) struct LeaseRow {
    pub lease_id: String,
    pub resource_id: String,
    pub holder_node_id: String,
    pub holder_attempt: u64,
    pub acquired_by_node_id: String,
    pub acquired_at: String,
}

pub(crate) struct PoolState {
    pub tier_order: Vec<String>,
    pub quota_groups: BTreeMap<String, QuotaGroupInput>,
    pub providers: BTreeMap<String, ProviderRow>,
    pub resources: BTreeMap<String, ResourceRow>,
    pub cooldowns: Vec<CooldownRow>,
    pub roles: BTreeMap<String, RoleRow>,
    pub leases: Vec<LeaseRow>,
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveResource {
    pub health: ResourceHealth,
    pub cooldown_until: Option<String>,
    pub remaining_ms: i64,
    pub effective_capacity: u32,
    pub active_leases: usize,
    pub available_slots: usize,
    pub probing_scopes: Vec<(String, String)>,
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn parse_duration_ms(input: &str) -> Result<i64, VlvError> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed != input {
        return Err(VlvError::usage(
            format!("invalid duration {input:?}; use positive composite durations like 90s, 30m, 2h22m, 1d12h"),
            json!({"argument": "--for", "value": input}),
        ));
    }
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut total_ms: i64 = 0;
    let mut seen_units = HashSet::new();
    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start || i == bytes.len() {
            return Err(VlvError::usage(
                format!("invalid duration {input:?}; expected <number><unit> segments with units d, h, m, s, or ms"),
                json!({"argument": "--for", "value": input}),
            ));
        }
        let amount: i64 = input[num_start..i].parse().map_err(|_| {
            VlvError::usage(
                format!("duration overflow in {input:?}"),
                json!({"argument": "--for", "value": input}),
            )
        })?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &input[unit_start..i];
        let mult: i64 = match unit {
            "d" => 86_400_000,
            "h" => 3_600_000,
            "m" => 60_000,
            "s" => 1_000,
            "ms" => 1,
            _ => {
                return Err(VlvError::usage(
                    format!("unknown duration unit {unit:?} in {input:?}; use d, h, m, s, or ms"),
                    json!({"argument": "--for", "value": input, "unit": unit}),
                ));
            }
        };
        if !seen_units.insert(unit) {
            return Err(VlvError::usage(
                format!("duplicate duration unit {unit:?} in {input:?}"),
                json!({"argument": "--for", "value": input, "unit": unit}),
            ));
        }
        let segment_ms = amount.checked_mul(mult).ok_or_else(|| {
            VlvError::usage(
                format!("duration overflow in {input:?}"),
                json!({"argument": "--for", "value": input}),
            )
        })?;
        total_ms = total_ms.checked_add(segment_ms).ok_or_else(|| {
            VlvError::usage(
                format!("duration overflow in {input:?}"),
                json!({"argument": "--for", "value": input}),
            )
        })?;
    }
    if total_ms <= 0 {
        return Err(VlvError::usage(
            format!("duration {input:?} must be strictly positive (> 0)"),
            json!({"argument": "--for", "value": input}),
        ));
    }
    Ok(total_ms)
}

pub(crate) fn load_pool_state(conn: &Connection, run_id: &str) -> Result<PoolState, VlvError> {
    let version = db::db_schema_version(conn)?;
    let (tier_order_raw, quota_groups_raw): (Option<String>, Option<String>) = if version >= 5 {
        conn.query_row(
            "SELECT tier_order_json, quota_groups_json FROM runs WHERE id = ?1",
            [run_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, None))
    } else {
        let tier_order_raw = conn
            .query_row(
                "SELECT tier_order_json FROM runs WHERE id = ?1",
                [run_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        (tier_order_raw, None)
    };
    let tier_order = match tier_order_raw {
        Some(raw) => serde_json::from_str::<Vec<String>>(&raw).map_err(|err| {
            VlvError::rule_rejected(
                RuleCode::DatabaseError,
                format!("corrupt tier_order_json on run {run_id}: {err}"),
                json!({"run_id": run_id}),
            )
        })?,
        None => DEFAULT_TIER_ORDER.iter().map(|s| (*s).to_owned()).collect(),
    };
    let quota_groups = match quota_groups_raw {
        Some(raw) => {
            serde_json::from_str::<BTreeMap<String, QuotaGroupInput>>(&raw).map_err(|err| {
                VlvError::rule_rejected(
                    RuleCode::DatabaseError,
                    format!("corrupt quota_groups_json on run {run_id}: {err}"),
                    json!({"run_id": run_id}),
                )
            })?
        }
        None => BTreeMap::new(),
    };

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
    let resource_sql = if version >= 5 {
        "SELECT resource_id, provider_id, model, model_id, cost_factor, quota_group, tier, quota_class, capacity,
                role_filter_mode, role_patterns_json, options_json, updated_at
         FROM resources WHERE run_id = ?1 ORDER BY resource_id"
    } else {
        "SELECT resource_id, provider_id, model, quota_group, tier, quota_class, capacity,
                role_filter_mode, role_patterns_json, options_json, updated_at
         FROM resources WHERE run_id = ?1 ORDER BY resource_id"
    };
    for row in db::query(conn, resource_sql, [run_id], |r| {
        let mode_str: String = r.get("role_filter_mode")?;
        let mode_index = r.as_ref().column_index("role_filter_mode")?;
        let role_filter_mode = mode_str.parse::<ResourceFilterMode>().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                mode_index,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })?;
        let model: Option<String> = r.get("model")?;
        let (model_id, cost_factor) = if version >= 5 {
            (
                r.get::<_, Option<String>>("model_id")?
                    .or_else(|| model.clone()),
                r.get("cost_factor")?,
            )
        } else {
            (model.clone(), 1.0)
        };
        Ok(ResourceRow {
            resource_id: r.get("resource_id")?,
            provider_id: r.get("provider_id")?,
            model,
            model_id,
            cost_factor,
            quota_group: r.get("quota_group")?,
            tier: r.get("tier")?,
            quota_class: r.get("quota_class")?,
            capacity: r.get("capacity")?,
            role_filter_mode,
            role_patterns: db::json_column(r, "role_patterns_json")?,
            options: db::json_column(r, "options_json")?,
            updated_at: r.get("updated_at")?,
        })
    })? {
        resources.insert(row.resource_id.clone(), row);
    }

    let cooldowns = db::query(
        conn,
        "SELECT scope_type, scope_id, health_state, cooldown_until, reason, evidence, actor_node_id, updated_at
         FROM resource_cooldowns WHERE run_id = ?1 ORDER BY scope_type, scope_id",
        [run_id],
        |r| {
            let until: String = r.get("cooldown_until")?;
            let until_ms = db::parse_rfc3339_epoch_ms(&until).map_err(|msg| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(msg)),
                )
            })?;
            Ok(CooldownRow {
                scope_type: r.get("scope_type")?,
                scope_id: r.get("scope_id")?,
                health_state: r.get("health_state")?,
                cooldown_until: until,
                cooldown_until_ms: until_ms,
                reason: r.get("reason")?,
                evidence: r.get("evidence")?,
                actor_node_id: r.get("actor_node_id")?,
                updated_at: r.get("updated_at")?,
            })
        },
    )?;

    let mut roles = BTreeMap::new();
    let role_sql = if version >= 5 {
        "SELECT role_name, min_tier, prefer_json, recommended_effort, allow_scarce, effort_overrides_json, on_exhausted, updated_at
         FROM resource_roles WHERE run_id = ?1 ORDER BY role_name"
    } else {
        "SELECT role_name, min_tier, prefer_json, recommended_effort, allow_scarce, on_exhausted, updated_at
         FROM resource_roles WHERE run_id = ?1 ORDER BY role_name"
    };
    for row in db::query(conn, role_sql, [run_id], |r| {
        let on_ex_str: String = r.get("on_exhausted")?;
        let on_ex_index = r.as_ref().column_index("on_exhausted")?;
        let on_exhausted = on_ex_str.parse::<OnExhausted>().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                on_ex_index,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })?;
        let (prefer, effort_overrides) = if version >= 5 {
            (
                db::json_column(r, "prefer_json")?,
                db::json_column(r, "effort_overrides_json")?,
            )
        } else {
            // Legacy flat preferences project to singleton groups, keeping model
            // tokens visible; selection resolves exact resource IDs only.
            let flat: Vec<String> = db::json_column(r, "prefer_json")?;
            (
                flat.into_iter().map(|entry| vec![entry]).collect(),
                BTreeMap::new(),
            )
        };
        Ok(RoleRow {
            role_name: r.get("role_name")?,
            min_tier: r.get("min_tier")?,
            prefer,
            recommended_effort: r.get("recommended_effort")?,
            allow_scarce: r.get::<_, i64>("allow_scarce")? != 0,
            effort_overrides,
            on_exhausted,
            updated_at: r.get("updated_at")?,
        })
    })? {
        roles.insert(row.role_name.clone(), row);
    }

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

    Ok(PoolState {
        tier_order,
        quota_groups,
        providers,
        resources,
        cooldowns,
        roles,
        leases,
    })
}

fn scope_matches_parts(
    resource_id: &str,
    quota_group: Option<&str>,
    provider_id: Option<&str>,
    scope_type: &str,
    scope_id: &str,
) -> bool {
    match scope_type {
        "resource" => resource_id == scope_id,
        "quota_group" => quota_group == Some(scope_id),
        "provider" => provider_id == Some(scope_id),
        _ => false,
    }
}

fn resource_matches_scope(res: &ResourceRow, scope_type: &str, scope_id: &str) -> bool {
    scope_matches_parts(
        &res.resource_id,
        res.quota_group.as_deref(),
        res.provider_id.as_deref(),
        scope_type,
        scope_id,
    )
}

fn policy_retains_cooldown_scope(
    policy: &ResourcePolicyInput,
    scope_type: &str,
    scope_id: &str,
) -> bool {
    match scope_type {
        "resource" => policy.resources.contains_key(scope_id),
        "quota_group" => policy
            .resources
            .values()
            .any(|r| r.quota_group.as_deref() == Some(scope_id)),
        "provider" => {
            policy.providers.contains_key(scope_id)
                || policy
                    .resources
                    .values()
                    .any(|r| r.provider.as_deref() == Some(scope_id))
        }
        _ => false,
    }
}

pub(crate) fn evaluate_resource(
    pool: &PoolState,
    res: &ResourceRow,
    now_ms: i64,
) -> EffectiveResource {
    let active_leases = pool
        .leases
        .iter()
        .filter(|l| l.resource_id == res.resource_id)
        .count();

    let mut max_cooldown_ms: Option<(i64, String)> = None;
    let mut probing_scopes = Vec::new();

    for cd in &pool.cooldowns {
        if !resource_matches_scope(res, &cd.scope_type, &cd.scope_id) {
            continue;
        }
        if now_ms < cd.cooldown_until_ms {
            match &max_cooldown_ms {
                Some((existing, _)) if *existing >= cd.cooldown_until_ms => {}
                _ => max_cooldown_ms = Some((cd.cooldown_until_ms, cd.cooldown_until.clone())),
            }
        } else {
            probing_scopes.push((cd.scope_type.clone(), cd.scope_id.clone()));
        }
    }

    if let Some((until_ms, until_str)) = max_cooldown_ms {
        return EffectiveResource {
            health: ResourceHealth::Cooldown,
            cooldown_until: Some(until_str),
            remaining_ms: (until_ms - now_ms).max(0),
            effective_capacity: 0,
            active_leases,
            available_slots: 0,
            probing_scopes: Vec::new(),
        };
    }

    if !probing_scopes.is_empty() {
        let mut scope_blocked = false;
        for (st, sid) in &probing_scopes {
            let scope_leases = pool
                .leases
                .iter()
                .filter(|l| {
                    pool.resources
                        .get(&l.resource_id)
                        .is_some_and(|r| resource_matches_scope(r, st, sid))
                })
                .count();
            if scope_leases >= 1 {
                scope_blocked = true;
                break;
            }
        }
        let eff_cap = res.capacity.min(1);
        let available_slots = if scope_blocked {
            0
        } else {
            (eff_cap as usize).saturating_sub(active_leases)
        };
        return EffectiveResource {
            health: ResourceHealth::Probing,
            cooldown_until: None,
            remaining_ms: 0,
            effective_capacity: eff_cap,
            active_leases,
            available_slots,
            probing_scopes,
        };
    }

    EffectiveResource {
        health: ResourceHealth::Available,
        cooldown_until: None,
        remaining_ms: 0,
        effective_capacity: res.capacity,
        active_leases,
        available_slots: (res.capacity as usize).saturating_sub(active_leases),
        probing_scopes: Vec::new(),
    }
}

fn provider_block_reason(pool: &PoolState, res: &ResourceRow) -> Option<&'static str> {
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
                .is_some_and(|m| provider.patterns.iter().any(|p| glob_match(p, m)));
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
                .is_some_and(|m| provider.patterns.iter().any(|p| glob_match(p, m)));
            if matched {
                Some("provider_denylist")
            } else {
                None
            }
        }
    }
}

fn role_filter_block_reason(res: &ResourceRow, role_name: &str) -> Option<&'static str> {
    match res.role_filter_mode {
        ResourceFilterMode::None => None,
        ResourceFilterMode::Allowlist => {
            if res.role_patterns.iter().any(|p| glob_match(p, role_name)) {
                None
            } else {
                Some("role_allowlist")
            }
        }
        ResourceFilterMode::Denylist => {
            if res.role_patterns.iter().any(|p| glob_match(p, role_name)) {
                Some("role_denylist")
            } else {
                None
            }
        }
    }
}

fn resolve_readonly_run_id(
    conn: &Connection,
    run_arg: Option<&str>,
    node_arg: Option<&str>,
) -> Result<Option<String>, VlvError> {
    let node = node_arg.map(|id| db::get_node(conn, id)).transpose()?;
    if let Some(id) = run_arg {
        db::get_run(conn, id)?;
    }
    check_run_scope(node.as_ref(), run_arg)?;
    if let Some(id) = run_arg {
        return Ok(Some(id.to_owned()));
    }
    if let Some(node) = node {
        return Ok(Some(node.run_id));
    }
    let roots = db::list_run_roots(conn, false, None)?;
    match roots.as_slice() {
        [] => Ok(None),
        [root] => Ok(Some(root.run_id.clone())),
        _ => Err(VlvError::rule_rejected(
            RuleCode::AmbiguousActiveRun,
            format!("{} runs are active; use --run to select one", roots.len()),
            json!({"candidate_roots": roots}),
        )),
    }
}

fn require_actor<'a>(actor: Option<&'a str>, command: &str) -> Result<&'a str, VlvError> {
    actor.ok_or_else(|| {
        VlvError::usage(
            format!("{command} requires --as <node_id>; supply the acting node ID"),
            json!({"argument": "--as"}),
        )
    })
}

fn validate_policy_input(input: &ResourcePolicyInput) -> Result<Vec<String>, VlvError> {
    let tier_order = match &input.tier_order {
        Some(list) => {
            if list.is_empty() {
                return Err(VlvError::usage(
                    "tier_order must be non-empty when specified",
                    json!({"field": "tier_order"}),
                ));
            }
            let mut seen = HashSet::new();
            for t in list {
                if t.trim().is_empty() {
                    return Err(VlvError::usage(
                        "tier_order entries must be non-blank",
                        json!({"field": "tier_order"}),
                    ));
                }
                if !seen.insert(t.as_str()) {
                    return Err(VlvError::usage(
                        format!("duplicate tier {t:?} in tier_order"),
                        json!({"field": "tier_order", "tier": t}),
                    ));
                }
            }
            list.clone()
        }
        None => DEFAULT_TIER_ORDER.iter().map(|s| (*s).to_owned()).collect(),
    };

    for (group, def) in &input.quota_groups {
        if group.trim().is_empty() {
            return Err(VlvError::usage(
                "quota group name must be non-blank",
                json!({"field": "quota_groups"}),
            ));
        }
        if !def.weight.is_finite() || def.weight <= 0.0 {
            return Err(VlvError::usage(
                format!("quota group {group:?} weight must be a positive finite number"),
                json!({"field": "quota_groups", "quota_group": group, "weight": def.weight}),
            ));
        }
    }

    for (pid, p) in &input.providers {
        if pid.trim().is_empty() {
            return Err(VlvError::usage(
                "provider ID must be non-blank",
                json!({"field": "providers"}),
            ));
        }
        if p.allowlist.is_some() && p.denylist.is_some() {
            return Err(VlvError::usage(
                format!("provider {pid:?} cannot specify both allowlist and denylist"),
                json!({"provider_id": pid, "fields": ["allowlist", "denylist"]}),
            ));
        }
    }

    for (rid, r) in &input.resources {
        if rid.trim().is_empty() {
            return Err(VlvError::usage(
                "resource ID must be non-blank",
                json!({"field": "resources"}),
            ));
        }
        for (field, val) in [
            ("provider", &r.provider),
            ("model", &r.model),
            ("model_id", &r.model_id),
            ("quota_group", &r.quota_group),
            ("quota_class", &r.quota_class),
        ] {
            if let Some(s) = val {
                if s.trim().is_empty() {
                    return Err(VlvError::usage(
                        format!("resource {rid:?} field {field} must be non-blank when specified"),
                        json!({"resource_id": rid, "field": field}),
                    ));
                }
            }
        }
        if !r.cost_factor.is_finite() || r.cost_factor <= 0.0 {
            return Err(VlvError::usage(
                format!("resource {rid:?} cost_factor must be a positive finite number"),
                json!({"resource_id": rid, "field": "cost_factor", "cost_factor": r.cost_factor}),
            ));
        }
        if r.capacity < 1 {
            return Err(VlvError::usage(
                format!("resource {rid:?} capacity must be >= 1"),
                json!({"resource_id": rid, "capacity": r.capacity}),
            ));
        }
        if r.allowed_roles.is_some() && r.disallowed_roles.is_some() {
            return Err(VlvError::usage(
                format!("resource {rid:?} cannot specify both allowed_roles and disallowed_roles"),
                json!({"resource_id": rid, "fields": ["allowed_roles", "disallowed_roles"]}),
            ));
        }
        if !r.options.is_object() {
            return Err(VlvError::usage(
                format!("resource {rid:?} options must be a JSON object"),
                json!({"resource_id": rid, "field": "options"}),
            ));
        }
        if let Some(tier) = &r.tier {
            if !tier_order.contains(tier) {
                return Err(VlvError::usage(
                    format!(
                        "resource {rid:?} tier {tier:?} is not in tier_order ({})",
                        tier_order.join(", ")
                    ),
                    json!({"resource_id": rid, "tier": tier, "tier_order": tier_order}),
                ));
            }
        }
    }

    for (role_name, role) in &input.roles {
        if role_name.trim().is_empty() {
            return Err(VlvError::usage(
                "role name must be non-blank",
                json!({"field": "roles"}),
            ));
        }
        if let Some(min_tier) = &role.min_tier {
            if !tier_order.contains(min_tier) {
                return Err(VlvError::usage(
                    format!(
                        "role {role_name:?} min_tier {min_tier:?} is not in tier_order ({})",
                        tier_order.join(", ")
                    ),
                    json!({"role_name": role_name, "min_tier": min_tier, "tier_order": tier_order}),
                ));
            }
        }
        if let Some(eff) = &role.recommended_effort {
            if eff.trim().is_empty() {
                return Err(VlvError::usage(
                    format!(
                        "role {role_name:?} recommended_effort must be non-blank when specified"
                    ),
                    json!({"role_name": role_name, "field": "recommended_effort"}),
                ));
            }
        }
        let mut seen_prefer = HashSet::new();
        for group in &role.prefer {
            for pref in group {
                if !input.resources.contains_key(pref) {
                    return Err(VlvError::usage(
                        format!(
                            "role {role_name:?} prefer entry {pref:?} must be a declared resource ID"
                        ),
                        json!({"role_name": role_name, "resource_id": pref}),
                    ));
                }
                if !seen_prefer.insert(pref.as_str()) {
                    return Err(VlvError::usage(
                        format!(
                            "role {role_name:?} repeats resource {pref:?} in prefer; each resource ID may appear only once"
                        ),
                        json!({"role_name": role_name, "resource_id": pref}),
                    ));
                }
            }
        }
        for (rid, effort) in &role.effort_overrides {
            if !input.resources.contains_key(rid) {
                return Err(VlvError::usage(
                    format!(
                        "role {role_name:?} effort_overrides key {rid:?} must be a declared resource ID"
                    ),
                    json!({"role_name": role_name, "resource_id": rid}),
                ));
            }
            if effort.trim().is_empty() {
                return Err(VlvError::usage(
                    format!(
                        "role {role_name:?} effort_overrides value for {rid:?} must be non-blank"
                    ),
                    json!({"role_name": role_name, "resource_id": rid, "field": "effort_overrides"}),
                ));
            }
        }
    }

    Ok(tier_order)
}

pub fn cmd_set(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceSetArgs,
) -> Result<CommandOutput, VlvError> {
    let policy: ResourcePolicyInput = read_json(&args.file, "resource_policy")?;
    let tier_order = validate_policy_input(&policy)?;

    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let run = if let Some(run_id) = &args.run {
            db::get_run(tx, run_id)?
        } else if let Some(actor_id) = actor {
            let actor_node = db::get_node(tx, actor_id)?;
            db::get_run(tx, &actor_node.run_id)?
        } else {
            let roots = db::list_run_roots(tx, false, None)?;
            match roots.as_slice() {
                [root] => db::get_run(tx, &root.run_id)?,
                _ => {
                    return Err(VlvError::usage(
                        "resource set requires --as <root_node_id>; supply the acting root node ID",
                        json!({"argument": "--as"}),
                    ));
                }
            }
        };
        let actor_node = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            None,
            WriteAction::ResourceSet,
        )?;

        let leased_resources: Vec<String> = db::query(
            tx,
            "SELECT DISTINCT resource_id FROM resource_leases WHERE run_id = ?1 ORDER BY resource_id",
            [&run.id],
            |row| row.get(0),
        )?;
        let blocked_removals: Vec<String> = leased_resources
            .into_iter()
            .filter(|rid| !policy.resources.contains_key(rid))
            .collect();
        if !blocked_removals.is_empty() {
            return Err(VlvError::conflict(
                format!(
                    "cannot remove resource(s) with active leases ({}); release or finish their holder nodes first",
                    blocked_removals.join(", ")
                ),
                json!({"run_id": run.id, "actively_leased_resources": blocked_removals}),
            ));
        }

        let now_ms = db::now_epoch_ms();
        let now = db::format_epoch_ms_rfc3339(now_ms);
        tx.execute(
            "UPDATE runs SET tier_order_json = ?1, quota_groups_json = ?2 WHERE id = ?3",
            params![
                json!(tier_order).to_string(),
                json!(policy.quota_groups).to_string(),
                run.id
            ],
        )?;

        tx.execute(
            "DELETE FROM resource_providers WHERE run_id = ?1",
            [&run.id],
        )?;
        for (pid, p) in &policy.providers {
            let (mode, patterns) = if let Some(list) = &p.allowlist {
                (ResourceFilterMode::Allowlist, list.as_slice())
            } else if let Some(list) = &p.denylist {
                (ResourceFilterMode::Denylist, list.as_slice())
            } else {
                (ResourceFilterMode::None, &[][..])
            };
            tx.execute(
                "INSERT INTO resource_providers(run_id, provider_id, disabled, filter_mode, patterns_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    run.id,
                    pid,
                    i64::from(p.disabled),
                    mode.as_str(),
                    json!(patterns).to_string(),
                    now
                ],
            )?;
        }

        for (rid, r) in &policy.resources {
            let (mode, patterns) = if let Some(list) = &r.allowed_roles {
                (ResourceFilterMode::Allowlist, list.as_slice())
            } else if let Some(list) = &r.disallowed_roles {
                (ResourceFilterMode::Denylist, list.as_slice())
            } else {
                (ResourceFilterMode::None, &[][..])
            };
            tx.execute(
                "INSERT INTO resources(run_id, resource_id, provider_id, model, model_id, cost_factor, quota_group, tier, quota_class,
                                       capacity, role_filter_mode, role_patterns_json, options_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(run_id, resource_id) DO UPDATE SET
                     provider_id = excluded.provider_id,
                     model = excluded.model,
                     model_id = excluded.model_id,
                     cost_factor = excluded.cost_factor,
                     quota_group = excluded.quota_group,
                     tier = excluded.tier,
                     quota_class = excluded.quota_class,
                     capacity = excluded.capacity,
                     role_filter_mode = excluded.role_filter_mode,
                     role_patterns_json = excluded.role_patterns_json,
                     options_json = excluded.options_json,
                     updated_at = excluded.updated_at",
                params![
                    run.id,
                    rid,
                    r.provider,
                    r.model,
                    r.model_id,
                    r.cost_factor,
                    r.quota_group,
                    r.tier,
                    r.quota_class,
                    r.capacity,
                    mode.as_str(),
                    json!(patterns).to_string(),
                    r.options.to_string(),
                    now
                ],
            )?;
        }

        let retained_ids: Vec<&str> = policy.resources.keys().map(String::as_str).collect();
        tx.execute(
            "DELETE FROM resources
             WHERE run_id = ?1 AND resource_id NOT IN (SELECT value FROM json_each(?2))",
            params![run.id, json!(retained_ids).to_string()],
        )?;

        tx.execute("DELETE FROM resource_roles WHERE run_id = ?1", [&run.id])?;
        for (role_name, role) in &policy.roles {
            tx.execute(
                "INSERT INTO resource_roles(run_id, role_name, min_tier, prefer_json, recommended_effort,
                                            allow_scarce, effort_overrides_json, on_exhausted, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    run.id,
                    role_name,
                    role.min_tier,
                    json!(role.prefer).to_string(),
                    role.recommended_effort,
                    i64::from(role.allow_scarce),
                    json!(role.effort_overrides).to_string(),
                    role.on_exhausted.as_str(),
                    now
                ],
            )?;
        }

        let existing_cds: Vec<(String, String, String)> = db::query(
            tx,
            "SELECT scope_type, scope_id, cooldown_until
             FROM resource_cooldowns WHERE run_id = ?1 ORDER BY scope_type, scope_id",
            [&run.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let mut cleared_cooldowns = 0usize;
        for (scope_type, scope_id, cooldown_until) in &existing_cds {
            let should_clear =
                args.reset_health || !policy_retains_cooldown_scope(&policy, scope_type, scope_id);
            if !should_clear {
                continue;
            }
            cleared_cooldowns += tx.execute(
                "DELETE FROM resource_cooldowns WHERE run_id = ?1 AND scope_type = ?2 AND scope_id = ?3",
                params![run.id, scope_type, scope_id],
            )?;
            let is_unexpired =
                db::parse_rfc3339_epoch_ms(cooldown_until).is_ok_and(|until_ms| now_ms < until_ms);
            let cleared_from = if is_unexpired { "cooldown" } else { "probing" };
            let reason = if args.reset_health {
                "reset_health"
            } else {
                "policy_removed"
            };
            let affected: Vec<&str> = if args.reset_health {
                policy
                    .resources
                    .iter()
                    .filter(|(rid, r)| {
                        scope_matches_parts(
                            rid,
                            r.quota_group.as_deref(),
                            r.provider.as_deref(),
                            scope_type,
                            scope_id,
                        )
                    })
                    .map(|(rid, _)| rid.as_str())
                    .collect()
            } else {
                Vec::new()
            };
            db::append_event(
                tx,
                &run.id,
                Some(&actor_node.id),
                "resource_recovered",
                Some(&actor_node.id),
                &json!({
                    "scope_type": scope_type,
                    "scope_id": scope_id,
                    "cleared_from": cleared_from,
                    "reason": reason,
                    "affected_resources": affected,
                }),
                &now,
            )?;
        }

        let event_data = json!({
            "tier_order": tier_order,
            "provider_count": policy.providers.len(),
            "resource_count": policy.resources.len(),
            "role_count": policy.roles.len(),
            "reset_health": args.reset_health,
            "cleared_cooldowns": cleared_cooldowns,
        });
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&actor_node.id),
            "resource_policy_set",
            Some(&actor_node.id),
            &event_data,
            &now,
        )?;

        Ok(output(
            "resource set",
            json!({
                "run_id": run.id,
                "tier_order": tier_order,
                "provider_count": policy.providers.len(),
                "resource_count": policy.resources.len(),
                "role_count": policy.roles.len(),
                "reset_health": args.reset_health,
                "cleared_cooldowns": cleared_cooldowns,
                "event_seq": event_seq,
            }),
        ))
    })
}

pub(crate) fn resource_snapshot_json(
    pool: &PoolState,
    now_ms: i64,
    resource_filter: Option<&str>,
    holder_filter: Option<&str>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for res in pool.resources.values() {
        if let Some(rf) = resource_filter {
            if res.resource_id != rf {
                continue;
            }
        }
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
            "model_id": res.model_id,
            "cost_factor": res.cost_factor,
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

pub fn cmd_status(state_dir: &Path, args: ResourceStatusArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_readonly(state_dir)?;
    let version = db::db_schema_version(&conn)?;
    let tx = conn.transaction()?;
    let run_id = resolve_readonly_run_id(&tx, args.run.as_deref(), args.node.as_deref())?;
    let Some(run_id) = run_id else {
        tx.commit()?;
        return Ok(output(
            "resource status",
            json!({
                "run_id": null,
                "run_active_nodes": 0,
                "tier_order": DEFAULT_TIER_ORDER,
                "quota_groups": {},
                "providers": [],
                "resources": [],
                "cooldowns": [],
                "roles": [],
            }),
        ));
    };
    let run_active_nodes = db::run_active_non_root_nodes(&tx, &run_id)?;
    if version < 4 {
        tx.commit()?;
        if let Some(rf) = &args.resource {
            return Err(VlvError::not_found(
                format!("resource {rf} does not exist in run {run_id}"),
                json!({"run_id": run_id, "resource_id": rf}),
            ));
        }
        return Ok(output(
            "resource status",
            json!({
                "run_id": run_id,
                "run_active_nodes": run_active_nodes,
                "tier_order": DEFAULT_TIER_ORDER,
                "quota_groups": {},
                "providers": [],
                "resources": [],
                "cooldowns": [],
                "roles": [],
            }),
        ));
    }
    let pool = load_pool_state(&tx, &run_id)?;
    tx.commit()?;

    let now_ms = db::now_epoch_ms();
    if let Some(rf) = &args.resource {
        if !pool.resources.contains_key(rf) {
            return Err(VlvError::not_found(
                format!("resource {rf} does not exist in run {run_id}"),
                json!({"run_id": run_id, "resource_id": rf}),
            ));
        }
    }
    let resources = resource_snapshot_json(
        &pool,
        now_ms,
        args.resource.as_deref(),
        args.node.as_deref(),
    );
    let providers: Vec<Value> = pool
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
    let cooldowns: Vec<Value> = pool
        .cooldowns
        .iter()
        .map(|cd| {
            let effective = if now_ms < cd.cooldown_until_ms {
                ResourceHealth::Cooldown
            } else {
                ResourceHealth::Probing
            };
            let remaining_ms = (cd.cooldown_until_ms - now_ms).max(0);
            json!({
                "scope_type": cd.scope_type,
                "scope_id": cd.scope_id,
                "stored_state": cd.health_state,
                "effective_state": effective,
                "cooldown_until": cd.cooldown_until,
                "remaining_ms": remaining_ms,
                "reason": cd.reason,
                "evidence": cd.evidence,
                "actor_node_id": cd.actor_node_id,
                "updated_at": cd.updated_at,
            })
        })
        .collect();
    let roles: Vec<Value> = pool
        .roles
        .values()
        .map(|r| {
            json!({
                "role_name": r.role_name,
                "min_tier": r.min_tier,
                "prefer": r.prefer,
                "recommended_effort": r.recommended_effort,
                "allow_scarce": r.allow_scarce,
                "effort_overrides": r.effort_overrides,
                "on_exhausted": r.on_exhausted,
                "updated_at": r.updated_at,
            })
        })
        .collect();
    Ok(output(
        "resource status",
        json!({
            "run_id": run_id,
            "run_active_nodes": run_active_nodes,
            "tier_order": pool.tier_order,
            "quota_groups": pool.quota_groups,
            "providers": providers,
            "resources": resources,
            "cooldowns": cooldowns,
            "roles": roles,
        }),
    ))
}

struct WaitRunner {
    timeout: Duration,
    poll_interval: Duration,
    #[cfg(test)]
    seams: WaitSeams,
}

impl WaitRunner {
    fn production() -> Self {
        Self {
            timeout: DEFAULT_WAIT_TIMEOUT,
            poll_interval: WAIT_POLL_INTERVAL,
            #[cfg(test)]
            seams: WaitSeams::default(),
        }
    }

    fn before_sleep(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.seams.before_sleep {
            hook();
        }
    }

    fn before_write(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.seams.before_write {
            hook();
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct WaitSeams {
    before_sleep: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    before_write: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

enum BundleStatus {
    Ready(ReadyBundle),
    Waitable(BundleWaitable),
    Fatal(Vec<BundleBlocker>),
}

enum SelectOutcome {
    Ready(SelectReady),
    Waitable {
        error: VlvError,
        earliest_cooldown_until_ms: Option<i64>,
    },
    Fatal(VlvError),
}

struct SelectReady {
    representatives: Vec<Representative>,
    skipped: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockerCause {
    Missing,
    HolderLease,
    ScopeConflict,
    Cooldown,
    CapacityExhausted,
    ProbingBusy,
}

impl BlockerCause {
    fn reason(self) -> &'static str {
        match self {
            Self::Missing => "not_found",
            Self::HolderLease => "holder_lease",
            Self::ScopeConflict => "scope_conflict",
            Self::Cooldown => "cooldown",
            Self::CapacityExhausted => "capacity_exhausted",
            Self::ProbingBusy => "probing_busy",
        }
    }
}

struct BundleBlocker {
    cause: BlockerCause,
    resource_id: String,
    error: VlvError,
    holders: Vec<String>,
    cooldown_until: Option<String>,
    remaining_ms: Option<i64>,
    scope_type: Option<String>,
    scope_id: Option<String>,
}

struct BundleWaitable {
    blockers: Vec<BundleBlocker>,
    earliest_cooldown_until_ms: Option<i64>,
}

impl BundleWaitable {
    fn into_sleep_parts(mut self) -> (VlvError, Option<i64>) {
        let error = self.blockers.remove(0).error;
        (error, self.earliest_cooldown_until_ms)
    }
}

fn first_fatal_error(mut blockers: Vec<BundleBlocker>) -> VlvError {
    blockers.remove(0).error
}

fn enrich_error_details(
    mut error: VlvError,
    update: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> VlvError {
    let details = match &mut error {
        VlvError::UsageError { details, .. }
        | VlvError::RuleRejected { details, .. }
        | VlvError::NotFound { details, .. }
        | VlvError::Conflict { details, .. } => details,
    };
    let map = details
        .as_mut()
        .and_then(Value::as_object_mut)
        .expect("internal VlvError carries object details");
    update(map);
    error
}

fn attach_wait_timeout(error: VlvError, waited_ms: u64) -> VlvError {
    enrich_error_details(error, |map| {
        map.insert("wait_timed_out".into(), json!(true));
        map.insert("waited_ms".into(), json!(waited_ms));
    })
}

fn missing_resource_error(run_id: &str, rid: &str) -> VlvError {
    VlvError::not_found(
        format!("resource {rid} does not exist in run {run_id}"),
        json!({"run_id": run_id, "resource_id": rid}),
    )
}

fn role_not_configured_error(state_dir: &Path, run_id: &str, role_name: &str) -> VlvError {
    let status_cmd = format_command(state_dir, &format!("resource status --run {run_id}"));
    VlvError::not_found(
        format!("resource role {role_name:?} is not configured in run {run_id}; run {status_cmd} to list configured roles (or configure roles via resource set as root)"),
        json!({"run_id": run_id, "role_name": role_name}),
    )
}

fn holder_conflict_error(holder_id: &str, actor_id: &str, rid: &str, lease_id: &str) -> VlvError {
    VlvError::conflict(
        format!(
            "node {holder_id} already holds lease {lease_id} on resource {rid:?} (no new leases were acquired); retry without that resource for any remaining resources, or release the existing lease via resource release (--for {holder_id} --as {actor_id}, plus --attempt <n> for non-root) first"
        ),
        json!({"resource_id": rid, "holder_node_id": holder_id, "lease_id": lease_id}),
    )
}

fn scope_conflict_error(
    actor_id: &str,
    rid: &str,
    scope_type: &str,
    scope_id: &str,
    is_select: bool,
    blocked_by: Option<&str>,
) -> VlvError {
    let code = if is_select {
        RuleCode::ResourceExhausted
    } else {
        RuleCode::CapacityExhausted
    };
    let cli_scope = if scope_type == "quota_group" {
        "quota-group"
    } else {
        scope_type
    };
    let mut details = json!({
        "resource_id": rid,
        "scope_type": scope_type,
        "scope_id": scope_id,
        "effective_capacity": 1,
    });
    if let Some(blocked_by) = blocked_by {
        details["blocked_by"] = json!(blocked_by);
    }
    VlvError::rule_rejected(
        code,
        format!(
            "probing scope {scope_type}:{scope_id} allows at most 1 active lease across the scope (no leases were acquired); retry with at most 1 resource in this scope, and only after that probe succeeds clear it via resource recover (--scope {cli_scope} --as {actor_id}, plus --attempt <n> for non-root)"
        ),
        details,
    )
}

fn blocking_holders(pool: &PoolState, res: &ResourceRow, eff: &EffectiveResource) -> Vec<String> {
    let mut holders = Vec::new();
    for lease in &pool.leases {
        let direct = lease.resource_id == res.resource_id;
        let in_probing_scope = eff.probing_scopes.iter().any(|(scope_type, scope_id)| {
            pool.resources
                .get(&lease.resource_id)
                .is_some_and(|r| resource_matches_scope(r, scope_type, scope_id))
        });
        if (direct || in_probing_scope) && !holders.iter().any(|h| h == &lease.holder_node_id) {
            holders.push(lease.holder_node_id.clone());
        }
    }
    holders
}

fn cooldown_blocked_error(res: &ResourceRow, eff: &EffectiveResource, is_select: bool) -> VlvError {
    if is_select {
        VlvError::rule_rejected(
            RuleCode::ResourceExhausted,
            format!(
                "cannot acquire additional resource {}: currently in cooldown until {}",
                res.resource_id,
                eff.cooldown_until.as_deref().unwrap_or("unknown")
            ),
            json!({
                "blocked_by": res.resource_id,
                "reason": "cooldown",
                "cooldown_until": eff.cooldown_until,
                "remaining_ms": eff.remaining_ms,
            }),
        )
    } else {
        VlvError::rule_rejected(
            RuleCode::ResourceCooldown,
            format!(
                "resource {} is in cooldown until {} ({} ms remaining)",
                res.resource_id,
                eff.cooldown_until.as_deref().unwrap_or("unknown"),
                eff.remaining_ms
            ),
            json!({
                "resource_id": res.resource_id,
                "cooldown_until": eff.cooldown_until,
                "remaining_ms": eff.remaining_ms,
            }),
        )
    }
}

fn capacity_blocked_error(
    state_dir: &Path,
    run_id: &str,
    res: &ResourceRow,
    eff: &EffectiveResource,
    holders: Vec<String>,
    is_select: bool,
) -> VlvError {
    let rid = &res.resource_id;
    let status_hint = format_command(state_dir, &format!("resource status --run {run_id}"));
    if is_select {
        VlvError::rule_rejected(
            RuleCode::ResourceExhausted,
            format!(
                "cannot acquire additional resource {rid:?}: effective capacity {} is exhausted; inspect active leases via {status_hint} and wait for active leases to finish",
                eff.effective_capacity
            ),
            json!({
                "blocked_by": rid,
                "reason": if eff.health == ResourceHealth::Probing { "probing_busy" } else { "capacity_exhausted" },
                "effective_capacity": eff.effective_capacity,
                "holders": holders,
            }),
        )
    } else {
        VlvError::rule_rejected(
            RuleCode::CapacityExhausted,
            format!(
                "resource {rid:?} has no available slots (effective_capacity={}, active_leases={}); inspect active leases via {status_hint} and wait for active leases to finish",
                eff.effective_capacity, eff.active_leases
            ),
            json!({
                "resource_id": rid,
                "effective_capacity": eff.effective_capacity,
                "active_leases": eff.active_leases,
                "holders": holders,
            }),
        )
    }
}

fn missing_blocker(run_id: &str, rid: &str) -> BundleBlocker {
    BundleBlocker {
        cause: BlockerCause::Missing,
        resource_id: rid.to_owned(),
        error: missing_resource_error(run_id, rid),
        holders: Vec::new(),
        cooldown_until: None,
        remaining_ms: None,
        scope_type: None,
        scope_id: None,
    }
}

fn holder_conflict_blocker(
    holder_id: &str,
    actor_id: &str,
    rid: &str,
    lease_id: &str,
) -> BundleBlocker {
    BundleBlocker {
        cause: BlockerCause::HolderLease,
        resource_id: rid.to_owned(),
        error: holder_conflict_error(holder_id, actor_id, rid, lease_id),
        holders: vec![holder_id.to_owned()],
        cooldown_until: None,
        remaining_ms: None,
        scope_type: None,
        scope_id: None,
    }
}

fn scope_conflict_blocker(
    actor_id: &str,
    rid: &str,
    cd: &CooldownRow,
    is_select: bool,
) -> BundleBlocker {
    BundleBlocker {
        cause: BlockerCause::ScopeConflict,
        resource_id: rid.to_owned(),
        error: scope_conflict_error(
            actor_id,
            rid,
            &cd.scope_type,
            &cd.scope_id,
            is_select,
            Some(rid),
        ),
        holders: Vec::new(),
        cooldown_until: None,
        remaining_ms: None,
        scope_type: Some(cd.scope_type.clone()),
        scope_id: Some(cd.scope_id.clone()),
    }
}

fn cooldown_blocker(res: &ResourceRow, eff: &EffectiveResource, is_select: bool) -> BundleBlocker {
    BundleBlocker {
        cause: BlockerCause::Cooldown,
        resource_id: res.resource_id.clone(),
        error: cooldown_blocked_error(res, eff, is_select),
        holders: Vec::new(),
        cooldown_until: eff.cooldown_until.clone(),
        remaining_ms: Some(eff.remaining_ms),
        scope_type: None,
        scope_id: None,
    }
}

fn capacity_blocker(
    state_dir: &Path,
    pool: &PoolState,
    run_id: &str,
    res: &ResourceRow,
    eff: &EffectiveResource,
    is_select: bool,
) -> BundleBlocker {
    let holders = blocking_holders(pool, res, eff);
    let cause = if eff.health == ResourceHealth::Probing {
        BlockerCause::ProbingBusy
    } else {
        BlockerCause::CapacityExhausted
    };
    BundleBlocker {
        cause,
        resource_id: res.resource_id.clone(),
        error: capacity_blocked_error(state_dir, run_id, res, eff, holders.clone(), is_select),
        holders,
        cooldown_until: None,
        remaining_ms: None,
        scope_type: None,
        scope_id: None,
    }
}

fn evaluate_bundle(
    state_dir: &Path,
    pool: &PoolState,
    run_id: &str,
    holder_id: &str,
    actor_id: &str,
    raw_ids: &[String],
    now_ms: i64,
    remaining_wait: Duration,
    waited_any: bool,
    is_select: bool,
) -> BundleStatus {
    let mut seen = HashSet::new();
    let mut deduped_ids = Vec::new();
    for id in raw_ids {
        if seen.insert(id.as_str()) {
            deduped_ids.push(id.clone());
        }
    }
    let rem_ceil_ms =
        remaining_wait.as_millis() + u128::from(remaining_wait.subsec_nanos() % 1_000_000 > 0);

    for rid in &deduped_ids {
        if !pool.resources.contains_key(rid) {
            return BundleStatus::Fatal(vec![missing_blocker(run_id, rid)]);
        }
    }
    for (idx, rid) in deduped_ids.iter().enumerate() {
        let res = &pool.resources[rid];
        for cd in &pool.cooldowns {
            if !resource_matches_scope(res, &cd.scope_type, &cd.scope_id) {
                continue;
            }
            for other_rid in &deduped_ids[..idx] {
                let other = &pool.resources[other_rid];
                if resource_matches_scope(other, &cd.scope_type, &cd.scope_id) {
                    return BundleStatus::Fatal(vec![scope_conflict_blocker(
                        actor_id, rid, cd, is_select,
                    )]);
                }
            }
        }
    }

    let effs: Vec<(&ResourceRow, EffectiveResource)> = deduped_ids
        .iter()
        .map(|rid| {
            let res = &pool.resources[rid];
            (res, evaluate_resource(pool, res, now_ms))
        })
        .collect();

    let mut fatal_cooldowns = Vec::new();
    for (res, eff) in &effs {
        if eff.health != ResourceHealth::Cooldown {
            continue;
        }
        let within_budget =
            (eff.remaining_ms as u128) <= rem_ceil_ms || (waited_any && remaining_wait.is_zero());
        if !within_budget {
            fatal_cooldowns.push(cooldown_blocker(res, eff, is_select));
        }
    }
    if !fatal_cooldowns.is_empty() {
        return BundleStatus::Fatal(fatal_cooldowns);
    }

    for rid in &deduped_ids {
        if let Some(existing) = pool
            .leases
            .iter()
            .find(|l| l.resource_id == *rid && l.holder_node_id == holder_id)
        {
            return BundleStatus::Fatal(vec![holder_conflict_blocker(
                holder_id,
                actor_id,
                rid,
                &existing.lease_id,
            )]);
        }
    }

    let mut blockers = Vec::new();
    let mut earliest_cooldown_until_ms: Option<i64> = None;
    let mut probing_scopes_to_mark = BTreeSet::new();
    for (res, eff) in &effs {
        if eff.health == ResourceHealth::Cooldown {
            let until_ms = now_ms.saturating_add(eff.remaining_ms);
            earliest_cooldown_until_ms = Some(match earliest_cooldown_until_ms {
                Some(existing) => existing.min(until_ms),
                None => until_ms,
            });
            blockers.push(cooldown_blocker(res, eff, is_select));
            continue;
        }
        if eff.available_slots == 0 {
            blockers.push(capacity_blocker(
                state_dir, pool, run_id, res, eff, is_select,
            ));
            continue;
        }
        for scope in &eff.probing_scopes {
            probing_scopes_to_mark.insert(scope.clone());
        }
    }
    if !blockers.is_empty() {
        return BundleStatus::Waitable(BundleWaitable {
            blockers,
            earliest_cooldown_until_ms,
        });
    }
    BundleStatus::Ready(ReadyBundle {
        deduped_ids,
        probing_scopes_to_mark,
    })
}

fn sleep_or_timeout(
    runner: &WaitRunner,
    start: Instant,
    deadline: Instant,
    error: VlvError,
    earliest_cooldown_until_ms: Option<i64>,
    waited_any: &mut bool,
) -> Result<(), VlvError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(attach_wait_timeout(
            error,
            start.elapsed().as_millis() as u64,
        ));
    }
    *waited_any = true;
    let mut sleep_duration = runner.poll_interval.min(rem);
    if let Some(until_ms) = earliest_cooldown_until_ms {
        let now_ms = db::now_epoch_ms();
        let cooldown_delta = Duration::from_millis((until_ms - now_ms).max(0) as u64);
        sleep_duration = sleep_duration.min(cooldown_delta);
    }
    runner.before_sleep();
    std::thread::sleep(sleep_duration);
    if Instant::now() >= deadline {
        return Err(attach_wait_timeout(
            error,
            start.elapsed().as_millis() as u64,
        ));
    }
    Ok(())
}

fn write_leases_tx(
    tx: &Transaction<'_>,
    run_id: &str,
    holder_id: &str,
    holder_attempt: u64,
    actor_id: &str,
    deduped_ids: &[String],
    probing_scopes_to_mark: &BTreeSet<(String, String)>,
    now_str: &str,
) -> Result<Vec<Value>, VlvError> {
    for (scope_type, scope_id) in probing_scopes_to_mark {
        tx.execute(
            "UPDATE resource_cooldowns SET health_state = 'probing', updated_at = ?1
             WHERE run_id = ?2 AND scope_type = ?3 AND scope_id = ?4 AND health_state = 'cooldown'",
            params![now_str, run_id, scope_type, scope_id],
        )?;
    }

    let mut created = Vec::with_capacity(deduped_ids.len());
    for rid in deduped_ids {
        let lease_id = db::next_id(tx, "lease")?;
        tx.execute(
            "INSERT INTO resource_leases(lease_id, run_id, resource_id, holder_node_id, holder_attempt,
                                         acquired_by_node_id, acquired_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                lease_id,
                run_id,
                rid.as_str(),
                holder_id,
                holder_attempt,
                actor_id,
                now_str
            ],
        )?;
        created.push(json!({
            "lease_id": lease_id,
            "resource_id": rid,
            "holder_node_id": holder_id,
            "holder_attempt": holder_attempt,
            "acquired_by_node_id": actor_id,
            "acquired_at": now_str,
        }));
    }

    let event_seq = db::append_event(
        tx,
        run_id,
        Some(holder_id),
        "resource_acquired",
        Some(actor_id),
        &json!({
            "holder_node_id": holder_id,
            "holder_attempt": holder_attempt,
            "leases": created,
        }),
        now_str,
    )?;
    for lease in &mut created {
        lease["event_seq"] = json!(event_seq);
    }
    Ok(created)
}

/// Validated lease bundle ready to write: deduplicated resource IDs plus the
/// probing scopes the acquisition must mark.
struct ReadyBundle {
    deduped_ids: Vec<String>,
    probing_scopes_to_mark: BTreeSet<(String, String)>,
}

/// Immediate (non-wait) acquisition validation. Returns the exact legacy error
/// paired with a structured blocker so select can reuse it as a skipped entry
/// when a later candidate's bundle succeeds.
fn validate_immediate_bundle(
    state_dir: &Path,
    pool: &PoolState,
    run_id: &str,
    holder_id: &str,
    actor_id: &str,
    requested_ids: &[String],
    now_ms: i64,
    is_select: bool,
) -> Result<ReadyBundle, BundleBlocker> {
    let mut deduped = Vec::new();
    let mut seen = HashSet::new();
    for id in requested_ids {
        if seen.insert(id.as_str()) {
            deduped.push(id.as_str());
        }
    }

    let mut probing_claims: HashMap<(String, String), usize> = HashMap::new();
    let mut probing_scopes_to_mark: BTreeSet<(String, String)> = BTreeSet::new();

    for &rid in &deduped {
        let Some(res) = pool.resources.get(rid) else {
            return Err(missing_blocker(run_id, rid));
        };
        if let Some(existing) = pool
            .leases
            .iter()
            .find(|l| l.resource_id == rid && l.holder_node_id == holder_id)
        {
            return Err(holder_conflict_blocker(
                holder_id,
                actor_id,
                rid,
                &existing.lease_id,
            ));
        }
        let eff = evaluate_resource(pool, res, now_ms);
        if eff.health == ResourceHealth::Cooldown {
            return Err(cooldown_blocker(res, &eff, is_select));
        }
        if eff.available_slots == 0 {
            let holders: Vec<String> = pool
                .leases
                .iter()
                .filter(|l| l.resource_id == rid)
                .map(|l| l.holder_node_id.clone())
                .collect();
            let cause = if eff.health == ResourceHealth::Probing {
                BlockerCause::ProbingBusy
            } else {
                BlockerCause::CapacityExhausted
            };
            return Err(BundleBlocker {
                cause,
                resource_id: rid.to_owned(),
                error: capacity_blocked_error(
                    state_dir,
                    run_id,
                    res,
                    &eff,
                    holders.clone(),
                    is_select,
                ),
                holders,
                cooldown_until: None,
                remaining_ms: None,
                scope_type: None,
                scope_id: None,
            });
        }
        for scope in &eff.probing_scopes {
            let entry = probing_claims.entry(scope.clone()).or_default();
            if *entry >= 1 {
                return Err(BundleBlocker {
                    cause: BlockerCause::ScopeConflict,
                    resource_id: rid.to_owned(),
                    error: scope_conflict_error(actor_id, rid, &scope.0, &scope.1, is_select, None),
                    holders: Vec::new(),
                    cooldown_until: None,
                    remaining_ms: None,
                    scope_type: Some(scope.0.clone()),
                    scope_id: Some(scope.1.clone()),
                });
            }
            *entry += 1;
            probing_scopes_to_mark.insert(scope.clone());
        }
    }

    Ok(ReadyBundle {
        deduped_ids: deduped.into_iter().map(str::to_owned).collect(),
        probing_scopes_to_mark,
    })
}

fn acquire_leases_tx(
    tx: &Transaction<'_>,
    state_dir: &Path,
    pool: &PoolState,
    run_id: &str,
    holder_id: &str,
    holder_attempt: u64,
    actor_id: &str,
    requested_ids: &[String],
    now_ms: i64,
    now_str: &str,
    is_select: bool,
) -> Result<Vec<Value>, VlvError> {
    let bundle = validate_immediate_bundle(
        state_dir,
        pool,
        run_id,
        holder_id,
        actor_id,
        requested_ids,
        now_ms,
        is_select,
    )
    .map_err(|blocker| blocker.error)?;
    write_leases_tx(
        tx,
        run_id,
        holder_id,
        holder_attempt,
        actor_id,
        &bundle.deduped_ids,
        &bundle.probing_scopes_to_mark,
        now_str,
    )
}

fn record_cooldown_expiry(next_expiry: &mut Option<(i64, String)>, until_str: &str) {
    if let Ok(until_ms) = db::parse_rfc3339_epoch_ms(until_str) {
        match next_expiry {
            Some((best_ms, _)) if *best_ms <= until_ms => {}
            _ => *next_expiry = Some((until_ms, until_str.to_owned())),
        }
    }
}

fn candidate_filter_reason(
    pool: &PoolState,
    role: &RoleRow,
    role_name: &str,
    min_rank: Option<usize>,
    res: &ResourceRow,
    exclude: &[String],
    exclude_model: &[String],
) -> Option<&'static str> {
    if let Some(reason) = provider_block_reason(pool, res) {
        return Some(reason);
    }
    if let Some(reason) = role_filter_block_reason(res, role_name) {
        return Some(reason);
    }
    if let Some(min_r) = min_rank {
        let tier_rank = |tier: &str| pool.tier_order.iter().position(|t| t == tier);
        let res_r = res.tier.as_deref().and_then(tier_rank);
        if res_r.is_none_or(|r| r < min_r) {
            return Some("below_min_tier");
        }
    }
    if !role.allow_scarce && res.quota_class.as_deref() == Some("scarce") {
        return Some("scarce_disallowed");
    }
    if exclude.iter().any(|x| x == &res.resource_id) {
        return Some("excluded_resource");
    }
    if let Some(model_id) = &res.model_id {
        if exclude_model.iter().any(|x| x == model_id) {
            return Some("excluded_model");
        }
    }
    None
}

/// One drawable quota pool inside a preference group. Ungrouped resources stay
/// separate even when their resource ID equals a quota group name.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum PoolKey<'a> {
    QuotaGroup(&'a str),
    Resource(&'a str),
}

fn pool_key(res: &ResourceRow) -> PoolKey<'_> {
    match res.quota_group.as_deref() {
        Some(group) => PoolKey::QuotaGroup(group),
        None => PoolKey::Resource(&res.resource_id),
    }
}

/// First eligible resource of a pool in the winning preference group, with the
/// full bundle already validated for acquisition.
struct Representative {
    resource_id: String,
    bundle: ReadyBundle,
}

struct CandidateFailure {
    resource_id: String,
    skipped_prefix_len: usize,
    status: BundleStatus,
}

struct SelectScan {
    representatives: Option<Vec<Representative>>,
    skipped: Vec<Value>,
    next_expiry: Option<(i64, String)>,
    on_exhausted: OnExhausted,
    failures: Vec<CandidateFailure>,
}

fn primary_availability(
    pool: &PoolState,
    res: &ResourceRow,
    now_ms: i64,
    next_expiry: &mut Option<(i64, String)>,
) -> Result<(), Value> {
    let eff = evaluate_resource(pool, res, now_ms);
    if eff.health == ResourceHealth::Cooldown {
        if let Some(until_str) = &eff.cooldown_until {
            record_cooldown_expiry(next_expiry, until_str);
        }
        return Err(json!({
            "resource_id": res.resource_id,
            "reason": "cooldown",
            "cooldown_until": eff.cooldown_until,
            "remaining_ms": eff.remaining_ms,
        }));
    }
    if eff.available_slots == 0 {
        let reason = if eff.health == ResourceHealth::Probing {
            "probing_busy"
        } else {
            "capacity_exhausted"
        };
        return Err(json!({"resource_id": res.resource_id, "reason": reason}));
    }
    Ok(())
}

/// Walk preference outer groups in order. Within a group, only the first
/// eligible resource per quota pool becomes a draw representative; a group with
/// any ready bundle precludes examining later groups. `acquisition_check`
/// supplies the mode-specific bundle decision for each primary-ready candidate.
/// In wait mode availability stays budget-aware inside the bundle check, so the
/// primary checks cover only the static filters.
fn scan_select(
    state_dir: &Path,
    pool: &PoolState,
    run_id: &str,
    role_name: &str,
    exclude: &[String],
    exclude_model: &[String],
    now_ms: i64,
    wait_mode: bool,
    acquisition_check: impl Fn(&ResourceRow) -> BundleStatus,
) -> Result<SelectScan, VlvError> {
    let Some(role) = pool.roles.get(role_name) else {
        return Err(role_not_configured_error(state_dir, run_id, role_name));
    };
    let tier_rank = |tier: &str| pool.tier_order.iter().position(|t| t == tier);
    let min_rank = role.min_tier.as_deref().and_then(tier_rank);
    let mut skipped = Vec::new();
    let mut next_expiry: Option<(i64, String)> = None;
    let mut failures = Vec::new();
    let mut seen_ids = HashSet::new();
    for group in &role.prefer {
        let mut representatives: Vec<Representative> = Vec::new();
        let mut represented_pools = BTreeSet::new();
        for rid in group {
            // Legacy v4 flat tokens are considered once; v5 rejects repeats at set.
            if !seen_ids.insert(rid.as_str()) {
                continue;
            }
            let Some(res) = pool.resources.get(rid) else {
                skipped.push(json!({"resource_id": rid, "reason": "not_found"}));
                continue;
            };
            if let Some(reason) = candidate_filter_reason(
                pool,
                role,
                role_name,
                min_rank,
                res,
                exclude,
                exclude_model,
            ) {
                skipped.push(json!({"resource_id": rid, "reason": reason}));
                continue;
            }
            if !wait_mode {
                if let Err(entry) = primary_availability(pool, res, now_ms, &mut next_expiry) {
                    skipped.push(entry);
                    continue;
                }
            }
            let skipped_prefix_len = skipped.len();
            match acquisition_check(res) {
                BundleStatus::Ready(bundle) => {
                    if represented_pools.insert(pool_key(res)) {
                        representatives.push(Representative {
                            resource_id: rid.clone(),
                            bundle,
                        });
                    }
                }
                BundleStatus::Waitable(waitable) => {
                    for blocker in &waitable.blockers {
                        if let Some(until_str) = &blocker.cooldown_until {
                            record_cooldown_expiry(&mut next_expiry, until_str);
                        }
                    }
                    skipped.push(skipped_entry_for_bundle(rid, &waitable.blockers));
                    failures.push(CandidateFailure {
                        resource_id: rid.clone(),
                        skipped_prefix_len,
                        status: BundleStatus::Waitable(waitable),
                    });
                }
                BundleStatus::Fatal(blockers) => {
                    for blocker in &blockers {
                        if let Some(until_str) = &blocker.cooldown_until {
                            record_cooldown_expiry(&mut next_expiry, until_str);
                        }
                    }
                    skipped.push(skipped_entry_for_bundle(rid, &blockers));
                    failures.push(CandidateFailure {
                        resource_id: rid.clone(),
                        skipped_prefix_len,
                        status: BundleStatus::Fatal(blockers),
                    });
                }
            }
        }
        if !representatives.is_empty() {
            return Ok(SelectScan {
                representatives: Some(representatives),
                skipped,
                next_expiry,
                on_exhausted: role.on_exhausted,
                failures,
            });
        }
    }
    Ok(SelectScan {
        representatives: None,
        skipped,
        next_expiry,
        on_exhausted: role.on_exhausted,
        failures,
    })
}

/// Convert the high 53 bits of SQLite `random()` interpreted as a u64 to [0, 1).
fn random_unit_interval(raw: i64) -> f64 {
    ((raw as u64) >> 11) as f64 / ((1u64 << 53) as f64)
}

/// Normalize weight/cost_factor in log space so extreme valid inputs neither
/// overflow nor all underflow.
fn normalized_pool_weights(entries: &[(f64, f64)]) -> Vec<f64> {
    let logs: Vec<f64> = entries
        .iter()
        .map(|(weight, cost_factor)| weight.ln() - cost_factor.ln())
        .collect();
    let max = logs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    logs.iter().map(|log| (log - max).exp()).collect()
}

/// Cumulative-interval pick with a last-positive-weight fallback for rounding.
fn pick_weighted_interval(weights: &[f64], draw: f64) -> usize {
    let total: f64 = weights.iter().sum();
    let target = draw * total;
    let mut cumulative = 0.0;
    let mut last_positive = None;
    for (index, weight) in weights.iter().enumerate() {
        if *weight > 0.0 {
            last_positive = Some(index);
        }
        cumulative += weight;
        if cumulative > target {
            return index;
        }
    }
    last_positive.expect("a weighted draw requires at least one positive weight")
}

/// Single effective draw over the winning group's pool representatives. No RNG
/// call when only one pool qualifies.
fn draw_representative(
    pool: &PoolState,
    representatives: &[Representative],
    conn: &Connection,
) -> Result<usize, VlvError> {
    if representatives.len() == 1 {
        return Ok(0);
    }
    let entries: Vec<(f64, f64)> = representatives
        .iter()
        .map(|rep| {
            let res = &pool.resources[&rep.resource_id];
            let weight = res
                .quota_group
                .as_deref()
                .and_then(|group| pool.quota_groups.get(group))
                .map_or(1.0, |group| group.weight);
            (weight, res.cost_factor)
        })
        .collect();
    let raw: i64 = conn.query_row("SELECT random()", [], |row| row.get(0))?;
    Ok(pick_weighted_interval(
        &normalized_pool_weights(&entries),
        random_unit_interval(raw),
    ))
}

fn resolved_recommended_effort(
    pool: &PoolState,
    role_name: &str,
    resource_id: &str,
) -> Option<String> {
    let role = &pool.roles[role_name];
    role.effort_overrides
        .get(resource_id)
        .cloned()
        .or_else(|| role.recommended_effort.clone())
}

fn selected_resource_json(
    pool: &PoolState,
    res: &ResourceRow,
    now_ms: i64,
    acquired: bool,
) -> Value {
    let eff = evaluate_resource(pool, res, now_ms);
    json!({
        "resource_id": res.resource_id,
        "provider_id": res.provider_id,
        "model": res.model,
        "model_id": res.model_id,
        "quota_group": res.quota_group,
        "tier": res.tier,
        "quota_class": res.quota_class,
        "options": res.options,
        "health": eff.health,
        "effective_capacity": eff.effective_capacity,
        "available_slots": if acquired { eff.available_slots.saturating_sub(1) } else { eff.available_slots },
    })
}

fn primary_exhaustion_error(
    role_name: &str,
    on_exhausted: OnExhausted,
    next_cooldown_expiry: Option<String>,
    skipped: Vec<Value>,
) -> VlvError {
    VlvError::rule_rejected(
        RuleCode::ResourceExhausted,
        format!(
            "no eligible available resource for role {:?} (on_exhausted: {}); inspect details.skipped and details.next_cooldown_expiry and honor on_exhausted rather than downgrading",
            role_name,
            on_exhausted.as_str()
        ),
        json!({
            "role": role_name,
            "on_exhausted": on_exhausted,
            "next_cooldown_expiry": next_cooldown_expiry,
            "skipped": skipped,
        }),
    )
}

/// Immediate failure keeps the legacy shapes: the first primary-ready
/// candidate's bundle error with the skipped prefix prior to it (enriched only
/// for RESOURCE_EXHAUSTED), or the original primary exhaustion payload.
fn immediate_select_failure(scan: SelectScan, role_name: &str) -> VlvError {
    let SelectScan {
        skipped,
        next_expiry,
        on_exhausted,
        failures,
        ..
    } = scan;
    if let Some(first) = failures.into_iter().next() {
        let BundleStatus::Fatal(mut blockers) = first.status else {
            unreachable!("immediate acquisition only produces ready or fatal bundles");
        };
        let mut error = blockers.remove(0).error;
        if let VlvError::RuleRejected {
            code: RuleCode::ResourceExhausted,
            details: Some(d),
            ..
        } = &mut error
        {
            d["role"] = json!(role_name);
            d["on_exhausted"] = json!(on_exhausted);
            d["next_cooldown_expiry"] = d.get("cooldown_until").cloned().unwrap_or(Value::Null);
            d["skipped"] = json!(skipped[..first.skipped_prefix_len]);
        }
        return error;
    }
    primary_exhaustion_error(
        role_name,
        on_exhausted,
        next_expiry.map(|(_, s)| s),
        skipped,
    )
}

fn union_blocker_holders(blockers: &[BundleBlocker]) -> Vec<String> {
    let mut holders = Vec::new();
    for blocker in blockers {
        for holder in &blocker.holders {
            if !holders.iter().any(|h| h == holder) {
                holders.push(holder.clone());
            }
        }
    }
    holders
}

fn skipped_entry_for_bundle(candidate_id: &str, blockers: &[BundleBlocker]) -> Value {
    let first = &blockers[0];
    let mut obj = serde_json::Map::new();
    obj.insert("resource_id".into(), json!(candidate_id));
    obj.insert("reason".into(), json!(first.cause.reason()));
    if first.resource_id != candidate_id {
        obj.insert("blocked_by".into(), json!(first.resource_id));
    }
    if let Some(until) = &first.cooldown_until {
        obj.insert("cooldown_until".into(), json!(until));
    }
    if let Some(remaining) = first.remaining_ms {
        obj.insert("remaining_ms".into(), json!(remaining));
    }
    if let Some(scope_type) = &first.scope_type {
        obj.insert("scope_type".into(), json!(scope_type));
    }
    if let Some(scope_id) = &first.scope_id {
        obj.insert("scope_id".into(), json!(scope_id));
    }
    let holders = union_blocker_holders(blockers);
    if !holders.is_empty() {
        obj.insert("holders".into(), json!(holders));
    }
    Value::Object(obj)
}

fn select_error_from_blockers(
    candidate_id: &str,
    mut blockers: Vec<BundleBlocker>,
    role_name: &str,
    on_exhausted: OnExhausted,
    next_cooldown_expiry: Option<String>,
    skipped: Vec<Value>,
) -> VlvError {
    let top_index = if blockers.len() > 1 && blockers[0].resource_id == candidate_id {
        1
    } else {
        0
    };
    let holders = union_blocker_holders(&blockers);
    let top = blockers.swap_remove(top_index);
    enrich_error_details(top.error, |map| {
        map.insert("role".into(), json!(role_name));
        map.insert("on_exhausted".into(), json!(on_exhausted));
        map.insert("next_cooldown_expiry".into(), json!(next_cooldown_expiry));
        map.insert("skipped".into(), json!(skipped));
        if !holders.is_empty() {
            map.insert("holders".into(), json!(holders));
        }
    })
}

fn evaluate_select_wait(
    state_dir: &Path,
    pool: &PoolState,
    run_id: &str,
    holder_id: &str,
    actor_id: &str,
    args: &ResourceSelectArgs,
    now_ms: i64,
    remaining_wait: Duration,
    waited_any: bool,
) -> Result<SelectOutcome, VlvError> {
    if !pool.roles.contains_key(&args.role) {
        return Err(role_not_configured_error(state_dir, run_id, &args.role));
    }
    for rid in &args.also {
        if !pool.resources.contains_key(rid) {
            return Err(missing_resource_error(run_id, rid));
        }
    }
    let scan = scan_select(
        state_dir,
        pool,
        run_id,
        &args.role,
        &args.exclude,
        &args.exclude_model,
        now_ms,
        true,
        |res| {
            let mut bundle_ids = Vec::with_capacity(1 + args.also.len());
            bundle_ids.push(res.resource_id.clone());
            bundle_ids.extend(args.also.iter().cloned());
            evaluate_bundle(
                state_dir,
                pool,
                run_id,
                holder_id,
                actor_id,
                &bundle_ids,
                now_ms,
                remaining_wait,
                waited_any,
                true,
            )
        },
    )?;
    if let Some(representatives) = scan.representatives {
        return Ok(SelectOutcome::Ready(SelectReady {
            representatives,
            skipped: scan.skipped,
        }));
    }
    Ok(wait_select_failure(scan, &args.role))
}

/// Wait failure keeps the established precedence: first waitable bundle sleeps;
/// all-holder-conflict eligible candidates return the raw CONFLICT; the first
/// other fatal bundle returns the enriched select error; otherwise the original
/// primary exhaustion payload.
fn wait_select_failure(scan: SelectScan, role_name: &str) -> SelectOutcome {
    let SelectScan {
        skipped,
        next_expiry,
        on_exhausted,
        mut failures,
        ..
    } = scan;
    let next_expiry_str = next_expiry.map(|(_, s)| s);
    if let Some(index) = failures
        .iter()
        .position(|f| matches!(f.status, BundleStatus::Waitable(_)))
    {
        let failure = failures.remove(index);
        let BundleStatus::Waitable(waitable) = failure.status else {
            unreachable!("position matched a waitable bundle");
        };
        let BundleWaitable {
            blockers,
            earliest_cooldown_until_ms,
        } = waitable;
        let error = select_error_from_blockers(
            &failure.resource_id,
            blockers,
            role_name,
            on_exhausted,
            next_expiry_str,
            skipped,
        );
        return SelectOutcome::Waitable {
            error,
            earliest_cooldown_until_ms,
        };
    }
    let holder_conflict_count = failures
        .iter()
        .filter(|f| {
            matches!(&f.status, BundleStatus::Fatal(blockers)
                if blockers.len() == 1 && blockers[0].cause == BlockerCause::HolderLease)
        })
        .count();
    if !failures.is_empty() && holder_conflict_count == failures.len() {
        let first = failures
            .into_iter()
            .next()
            .expect("holder conflict error recorded");
        let BundleStatus::Fatal(mut blockers) = first.status else {
            unreachable!("holder conflict failures are fatal bundles");
        };
        return SelectOutcome::Fatal(blockers.remove(0).error);
    }
    if let Some(index) = failures.iter().position(|f| match &f.status {
        BundleStatus::Fatal(blockers) => {
            let primary_only_cooldown_fatal = blockers.len() == 1
                && blockers[0].cause == BlockerCause::Cooldown
                && blockers[0].resource_id == f.resource_id;
            let holder_only_fatal =
                blockers.len() == 1 && blockers[0].cause == BlockerCause::HolderLease;
            // Primary candidate cooldown is skipped in favor of later candidates.
            !primary_only_cooldown_fatal && !holder_only_fatal
        }
        _ => false,
    }) {
        let failure = failures.remove(index);
        let BundleStatus::Fatal(blockers) = failure.status else {
            unreachable!("position matched a fatal bundle");
        };
        return SelectOutcome::Fatal(select_error_from_blockers(
            &failure.resource_id,
            blockers,
            role_name,
            on_exhausted,
            next_expiry_str,
            skipped,
        ));
    }
    SelectOutcome::Fatal(primary_exhaustion_error(
        role_name,
        on_exhausted,
        next_expiry_str,
        skipped,
    ))
}

pub fn cmd_select(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceSelectArgs,
) -> Result<CommandOutput, VlvError> {
    required_text(&args.role, "--role")?;

    if !args.acquire {
        let mut conn = db::open_db_readonly(state_dir)?;
        let version = db::db_schema_version(&conn)?;
        let tx = conn.transaction()?;
        let run_id = resolve_readonly_run_id(&tx, args.run.as_deref(), None)?.ok_or_else(|| {
            VlvError::not_found(
                "no active run found; specify --run <run_id>",
                json!({"argument": "--run"}),
            )
        })?;
        if version < 4 {
            return Err(VlvError::not_found(
                format!("resource role {:?} is not configured (schema v3); start a new v{} run in a fresh state directory via vlv --state <fresh_dir> init ... and configure roles with vlv resource set", args.role, db::CURRENT_SCHEMA_VERSION),
                json!({"run_id": run_id, "role_name": args.role}),
            ));
        }
        let pool = load_pool_state(&tx, &run_id)?;
        let now_ms = db::now_epoch_ms();
        // Preview makes its own choice in the read transaction and never
        // reserves a candidate.
        let scan = scan_select(
            state_dir,
            &pool,
            &run_id,
            &args.role,
            &args.exclude,
            &args.exclude_model,
            now_ms,
            false,
            |_| {
                BundleStatus::Ready(ReadyBundle {
                    deduped_ids: Vec::new(),
                    probing_scopes_to_mark: BTreeSet::new(),
                })
            },
        )?;
        let Some(representatives) = scan.representatives else {
            return Err(primary_exhaustion_error(
                &args.role,
                scan.on_exhausted,
                scan.next_expiry.map(|(_, s)| s),
                scan.skipped,
            ));
        };
        let index = draw_representative(&pool, &representatives, &tx)?;
        tx.commit()?;
        let winner = &representatives[index];
        let res = &pool.resources[&winner.resource_id];
        let recommended_effort =
            resolved_recommended_effort(&pool, &args.role, &winner.resource_id);
        return Ok(output(
            "resource select",
            json!({
                "run_id": run_id,
                "role": args.role,
                "recommended_effort": recommended_effort,
                "selected": selected_resource_json(&pool, res, now_ms, false),
                "acquired": false,
                "leases": [],
                "skipped": scan.skipped,
            }),
        ));
    }

    let actor_id = require_actor(actor, "resource select --acquire")?;
    if args.wait {
        return select_wait(state_dir, actor_id, args, &WaitRunner::production());
    }
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let holder_id = args.for_node.as_deref().unwrap_or(actor_id);
        let holder = db::get_node(tx, holder_id)?;
        check_run_scope(Some(&holder), args.run.as_deref())?;
        let run = db::get_run(tx, &holder.run_id)?;
        let actor_node = authorize_write(
            tx,
            state_dir,
            Some(actor_id),
            args.attempt,
            &run,
            Some(&holder),
            WriteAction::ResourceAcquire,
        )?;
        require_status(
            &holder,
            state_dir,
            "resource select --acquire",
            &[NodeStatus::Pending, NodeStatus::Active],
        )?;

        let pool = load_pool_state(tx, &run.id)?;
        let now_ms = db::now_epoch_ms();
        let now_str = db::format_epoch_ms_rfc3339(now_ms);
        let scan = scan_select(
            state_dir,
            &pool,
            &run.id,
            &args.role,
            &args.exclude,
            &args.exclude_model,
            now_ms,
            false,
            |res| {
                let mut bundle_ids = Vec::with_capacity(1 + args.also.len());
                bundle_ids.push(res.resource_id.clone());
                bundle_ids.extend(args.also.iter().cloned());
                match validate_immediate_bundle(
                    state_dir,
                    &pool,
                    &run.id,
                    &holder.id,
                    &actor_node.id,
                    &bundle_ids,
                    now_ms,
                    true,
                ) {
                    Ok(bundle) => BundleStatus::Ready(bundle),
                    Err(blocker) => BundleStatus::Fatal(vec![blocker]),
                }
            },
        )?;
        let Some(representatives) = scan.representatives else {
            return Err(immediate_select_failure(scan, &args.role));
        };
        let index = draw_representative(&pool, &representatives, tx)?;
        let winner = &representatives[index];
        let leases = write_leases_tx(
            tx,
            &run.id,
            &holder.id,
            holder.attempt,
            &actor_node.id,
            &winner.bundle.deduped_ids,
            &winner.bundle.probing_scopes_to_mark,
            &now_str,
        )?;

        let res = &pool.resources[&winner.resource_id];
        let recommended_effort =
            resolved_recommended_effort(&pool, &args.role, &winner.resource_id);
        Ok(output(
            "resource select",
            json!({
                "run_id": run.id,
                "role": args.role,
                "recommended_effort": recommended_effort,
                "selected": selected_resource_json(&pool, res, now_ms, true),
                "acquired": true,
                "holder_node_id": holder.id,
                "leases": leases,
                "skipped": scan.skipped,
            }),
        ))
    })
}

pub fn cmd_acquire(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceAcquireArgs,
) -> Result<CommandOutput, VlvError> {
    let actor_id = require_actor(actor, "resource acquire")?;
    if args.wait {
        return acquire_wait(state_dir, actor_id, args, &WaitRunner::production());
    }
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let holder_id = args.for_node.as_deref().unwrap_or(actor_id);
        let holder = db::get_node(tx, holder_id)?;
        let run = db::get_run(tx, &holder.run_id)?;
        let actor_node = authorize_write(
            tx,
            state_dir,
            Some(actor_id),
            args.attempt,
            &run,
            Some(&holder),
            WriteAction::ResourceAcquire,
        )?;
        require_status(
            &holder,
            state_dir,
            "resource acquire",
            &[NodeStatus::Pending, NodeStatus::Active],
        )?;

        let pool = load_pool_state(tx, &run.id)?;
        let now_ms = db::now_epoch_ms();
        let now_str = db::format_epoch_ms_rfc3339(now_ms);
        let leases = acquire_leases_tx(
            tx,
            state_dir,
            &pool,
            &run.id,
            &holder.id,
            holder.attempt,
            &actor_node.id,
            &args.resources,
            now_ms,
            &now_str,
            false,
        )?;
        Ok(output(
            "resource acquire",
            json!({
                "run_id": run.id,
                "holder_node_id": holder.id,
                "leases": leases,
            }),
        ))
    })
}

struct AcquireWaitTxEval {
    decision: BundleStatus,
    holder_id: String,
    holder_attempt: u64,
    actor_node_id: String,
    run_id: String,
    now_ms: i64,
}

fn eval_acquire_wait_tx(
    tx: &Transaction<'_>,
    state_dir: &Path,
    actor_id: &str,
    args: &ResourceAcquireArgs,
    deadline: Instant,
    waited_any: bool,
) -> Result<AcquireWaitTxEval, VlvError> {
    let holder_id = args.for_node.as_deref().unwrap_or(actor_id);
    let holder = db::get_node(tx, holder_id)?;
    let run = db::get_run(tx, &holder.run_id)?;
    let actor_node = authorize_write(
        tx,
        state_dir,
        Some(actor_id),
        args.attempt,
        &run,
        Some(&holder),
        WriteAction::ResourceAcquire,
    )?;
    require_status(
        &holder,
        state_dir,
        "resource acquire",
        &[NodeStatus::Pending, NodeStatus::Active],
    )?;
    let pool = load_pool_state(tx, &run.id)?;
    let now_ms = db::now_epoch_ms();
    let rem = deadline.saturating_duration_since(Instant::now());
    let decision = evaluate_bundle(
        state_dir,
        &pool,
        &run.id,
        &holder.id,
        &actor_node.id,
        &args.resources,
        now_ms,
        rem,
        waited_any,
        false,
    );
    Ok(AcquireWaitTxEval {
        decision,
        holder_id: holder.id,
        holder_attempt: holder.attempt,
        actor_node_id: actor_node.id,
        run_id: run.id,
        now_ms,
    })
}

fn acquire_wait(
    state_dir: &Path,
    actor_id: &str,
    args: ResourceAcquireArgs,
    runner: &WaitRunner,
) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_existing(state_dir)?;
    let start = Instant::now();
    let deadline = start + runner.timeout;
    let mut waited_any = false;
    loop {
        let waitable = {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
            let preflight =
                eval_acquire_wait_tx(&tx, state_dir, actor_id, &args, deadline, waited_any)?;
            tx.commit()?;
            match preflight.decision {
                BundleStatus::Fatal(blockers) => return Err(first_fatal_error(blockers)),
                BundleStatus::Waitable(waitable) => Some(waitable),
                BundleStatus::Ready(_) => {
                    runner.before_write();
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    let write_eval = eval_acquire_wait_tx(
                        &tx, state_dir, actor_id, &args, deadline, waited_any,
                    )?;
                    match write_eval.decision {
                        BundleStatus::Ready(bundle) => {
                            let now_str = db::format_epoch_ms_rfc3339(write_eval.now_ms);
                            let leases = write_leases_tx(
                                &tx,
                                &write_eval.run_id,
                                &write_eval.holder_id,
                                write_eval.holder_attempt,
                                &write_eval.actor_node_id,
                                &bundle.deduped_ids,
                                &bundle.probing_scopes_to_mark,
                                &now_str,
                            )?;
                            tx.commit()?;
                            return Ok(output(
                                "resource acquire",
                                json!({
                                    "run_id": write_eval.run_id,
                                    "holder_node_id": write_eval.holder_id,
                                    "leases": leases,
                                    "waited_ms": start.elapsed().as_millis() as u64,
                                }),
                            ));
                        }
                        BundleStatus::Fatal(blockers) => {
                            drop(tx);
                            return Err(first_fatal_error(blockers));
                        }
                        BundleStatus::Waitable(waitable) => {
                            drop(tx);
                            Some(waitable)
                        }
                    }
                }
            }
        };
        if let Some(waitable) = waitable {
            let (error, earliest_cooldown_until_ms) = waitable.into_sleep_parts();
            sleep_or_timeout(
                runner,
                start,
                deadline,
                error,
                earliest_cooldown_until_ms,
                &mut waited_any,
            )?;
        }
    }
}

struct SelectWaitTxEval {
    outcome: SelectOutcome,
    holder_id: String,
    holder_attempt: u64,
    actor_node_id: String,
    run_id: String,
    pool: PoolState,
    now_ms: i64,
}

fn eval_select_wait_tx(
    tx: &Transaction<'_>,
    state_dir: &Path,
    actor_id: &str,
    args: &ResourceSelectArgs,
    deadline: Instant,
    waited_any: bool,
) -> Result<SelectWaitTxEval, VlvError> {
    let holder_id = args.for_node.as_deref().unwrap_or(actor_id);
    let holder = db::get_node(tx, holder_id)?;
    check_run_scope(Some(&holder), args.run.as_deref())?;
    let run = db::get_run(tx, &holder.run_id)?;
    let actor_node = authorize_write(
        tx,
        state_dir,
        Some(actor_id),
        args.attempt,
        &run,
        Some(&holder),
        WriteAction::ResourceAcquire,
    )?;
    require_status(
        &holder,
        state_dir,
        "resource select --acquire",
        &[NodeStatus::Pending, NodeStatus::Active],
    )?;
    let pool = load_pool_state(tx, &run.id)?;
    let now_ms = db::now_epoch_ms();
    let rem = deadline.saturating_duration_since(Instant::now());
    let outcome = evaluate_select_wait(
        state_dir,
        &pool,
        &run.id,
        &holder.id,
        &actor_node.id,
        args,
        now_ms,
        rem,
        waited_any,
    )?;
    Ok(SelectWaitTxEval {
        outcome,
        holder_id: holder.id,
        holder_attempt: holder.attempt,
        actor_node_id: actor_node.id,
        run_id: run.id,
        pool,
        now_ms,
    })
}

fn select_wait(
    state_dir: &Path,
    actor_id: &str,
    args: ResourceSelectArgs,
    runner: &WaitRunner,
) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_existing(state_dir)?;
    let start = Instant::now();
    let deadline = start + runner.timeout;
    let mut waited_any = false;
    loop {
        let waitable = {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
            let preflight =
                eval_select_wait_tx(&tx, state_dir, actor_id, &args, deadline, waited_any)?;
            tx.commit()?;
            match preflight.outcome {
                SelectOutcome::Fatal(err) => return Err(err),
                SelectOutcome::Waitable {
                    error,
                    earliest_cooldown_until_ms,
                } => Some((error, earliest_cooldown_until_ms)),
                SelectOutcome::Ready(_) => {
                    runner.before_write();
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    let write_eval =
                        eval_select_wait_tx(&tx, state_dir, actor_id, &args, deadline, waited_any)?;
                    match write_eval.outcome {
                        SelectOutcome::Ready(ready) => {
                            // The write tx re-checked the current policy; make the
                            // single effective draw here, never in the preflight.
                            let index =
                                draw_representative(&write_eval.pool, &ready.representatives, &tx)?;
                            let winner = &ready.representatives[index];
                            let now_str = db::format_epoch_ms_rfc3339(write_eval.now_ms);
                            let leases = write_leases_tx(
                                &tx,
                                &write_eval.run_id,
                                &write_eval.holder_id,
                                write_eval.holder_attempt,
                                &write_eval.actor_node_id,
                                &winner.bundle.deduped_ids,
                                &winner.bundle.probing_scopes_to_mark,
                                &now_str,
                            )?;
                            tx.commit()?;
                            let res = write_eval
                                .pool
                                .resources
                                .get(&winner.resource_id)
                                .expect("selected resource is present in pool snapshot");
                            let recommended_effort = resolved_recommended_effort(
                                &write_eval.pool,
                                &args.role,
                                &winner.resource_id,
                            );
                            return Ok(output(
                                "resource select",
                                json!({
                                    "run_id": write_eval.run_id,
                                    "role": args.role,
                                    "recommended_effort": recommended_effort,
                                    "selected": selected_resource_json(&write_eval.pool, res, write_eval.now_ms, true),
                                    "acquired": true,
                                    "holder_node_id": write_eval.holder_id,
                                    "leases": leases,
                                    "skipped": ready.skipped,
                                    "waited_ms": start.elapsed().as_millis() as u64,
                                }),
                            ));
                        }
                        SelectOutcome::Fatal(err) => {
                            drop(tx);
                            return Err(err);
                        }
                        SelectOutcome::Waitable {
                            error,
                            earliest_cooldown_until_ms,
                        } => {
                            drop(tx);
                            Some((error, earliest_cooldown_until_ms))
                        }
                    }
                }
            }
        };
        if let Some((error, earliest_cooldown_until_ms)) = waitable {
            sleep_or_timeout(
                runner,
                start,
                deadline,
                error,
                earliest_cooldown_until_ms,
                &mut waited_any,
            )?;
        }
    }
}

pub fn cmd_release(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceReleaseArgs,
) -> Result<CommandOutput, VlvError> {
    if !args.all && args.resources.is_empty() {
        return Err(VlvError::usage(
            "resource release requires one or more <RESOURCE_ID> arguments or --all",
            json!({"arguments": ["<RESOURCE_ID>", "--all"]}),
        ));
    }
    let actor_id = require_actor(actor, "resource release")?;
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let holder_id = args.for_node.as_deref().unwrap_or(actor_id);
        let holder = db::get_node(tx, holder_id)?;
        let run = db::get_run(tx, &holder.run_id)?;
        let actor_node = authorize_write(
            tx,
            state_dir,
            Some(actor_id),
            args.attempt,
            &run,
            Some(&holder),
            WriteAction::ResourceRelease,
        )?;

        let now_ms = db::now_epoch_ms();
        let now = db::format_epoch_ms_rfc3339(now_ms);
        let leases = if args.all {
            db::release_leases_for_nodes(
                tx,
                &run.id,
                std::slice::from_ref(&holder.id),
                &actor_node.id,
                "explicit_release",
                &now,
            )?
        } else {
            let res_json = json!(args.resources).to_string();
            let matching = db::query(
                tx,
                "SELECT lease_id, resource_id, holder_node_id, holder_attempt
                 FROM resource_leases
                 WHERE run_id = ?1 AND holder_node_id = ?2
                   AND resource_id IN (SELECT value FROM json_each(?3))
                 ORDER BY rowid",
                params![run.id, holder.id, res_json],
                |r| {
                    Ok(json!({
                        "lease_id": r.get::<_, String>("lease_id")?,
                        "resource_id": r.get::<_, String>("resource_id")?,
                        "holder_node_id": r.get::<_, String>("holder_node_id")?,
                        "holder_attempt": r.get::<_, u64>("holder_attempt")?,
                    }))
                },
            )?;
            if !matching.is_empty() {
                tx.execute(
                    "DELETE FROM resource_leases
                     WHERE run_id = ?1 AND holder_node_id = ?2
                       AND resource_id IN (SELECT value FROM json_each(?3))",
                    params![run.id, holder.id, res_json],
                )?;
                db::append_event(
                    tx,
                    &run.id,
                    Some(&holder.id),
                    "resource_released",
                    Some(&actor_node.id),
                    &json!({
                        "reason": "explicit_release",
                        "leases": matching,
                    }),
                    &now,
                )?;
            }
            matching
        };

        Ok(output(
            "resource release",
            json!({
                "run_id": run.id,
                "holder_node_id": holder.id,
                "released_leases": leases,
            }),
        ))
    })
}

fn resolve_cooldown_scope(
    pool: &PoolState,
    run_id: &str,
    target: &str,
    scope: CooldownScope,
) -> Result<(String, String, Vec<String>), VlvError> {
    let has_quota_group = |qg: &str| {
        pool.resources
            .values()
            .any(|r| r.quota_group.as_deref() == Some(qg))
    };
    let has_provider = |p: &str| {
        pool.providers.contains_key(p)
            || pool
                .resources
                .values()
                .any(|r| r.provider_id.as_deref() == Some(p))
    };

    let (scope_type, scope_id) = match scope {
        CooldownScope::Auto => {
            if let Some(res) = pool.resources.get(target) {
                if let Some(qg) = &res.quota_group {
                    ("quota_group".to_owned(), qg.clone())
                } else {
                    ("resource".to_owned(), res.resource_id.clone())
                }
            } else if has_quota_group(target) {
                ("quota_group".to_owned(), target.to_owned())
            } else if has_provider(target) {
                ("provider".to_owned(), target.to_owned())
            } else {
                return Err(VlvError::not_found(
                    format!(
                        "target {target:?} does not match any resource, quota_group, or provider in run {run_id}"
                    ),
                    json!({"run_id": run_id, "target": target, "scope": "auto"}),
                ));
            }
        }
        CooldownScope::Resource => {
            if !pool.resources.contains_key(target) {
                return Err(VlvError::not_found(
                    format!("resource {target:?} does not exist in run {run_id}"),
                    json!({"run_id": run_id, "target": target, "scope": "resource"}),
                ));
            }
            ("resource".to_owned(), target.to_owned())
        }
        CooldownScope::QuotaGroup => {
            if !has_quota_group(target) {
                return Err(VlvError::not_found(
                    format!("quota_group {target:?} does not exist in run {run_id}"),
                    json!({"run_id": run_id, "target": target, "scope": "quota-group"}),
                ));
            }
            ("quota_group".to_owned(), target.to_owned())
        }
        CooldownScope::Provider => {
            if !has_provider(target) {
                return Err(VlvError::not_found(
                    format!("provider {target:?} does not exist in run {run_id}"),
                    json!({"run_id": run_id, "target": target, "scope": "provider"}),
                ));
            }
            ("provider".to_owned(), target.to_owned())
        }
    };

    let affected: Vec<String> = pool
        .resources
        .values()
        .filter(|r| resource_matches_scope(r, &scope_type, &scope_id))
        .map(|r| r.resource_id.clone())
        .collect();
    Ok((scope_type, scope_id, affected))
}

pub fn cmd_cooldown(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceCooldownArgs,
) -> Result<CommandOutput, VlvError> {
    required_text(&args.reason, "--reason")?;
    let actor_id = require_actor(actor, "resource cooldown")?;
    enum ParsedCooldownTime {
        Until(i64),
        For(i64),
    }
    let parsed_time = match (&args.until, &args.for_duration) {
        (Some(until), None) => {
            let parsed = db::parse_rfc3339_epoch_ms(until).map_err(|msg| {
                VlvError::usage(
                    format!("invalid --until timestamp: {msg}; pass a future RFC3339 timestamp with timezone or use --for 30m"),
                    json!({"argument": "--until", "value": until}),
                )
            })?;
            ParsedCooldownTime::Until(parsed)
        }
        (None, Some(dur)) => ParsedCooldownTime::For(parse_duration_ms(dur)?),
        _ => {
            return Err(VlvError::usage(
                "resource cooldown requires exactly one of --until <RFC3339> or --for <DURATION>",
                json!({"arguments": ["--until", "--for"]}),
            ));
        }
    };

    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let actor_node = db::get_node(tx, actor_id)?;
        let run = db::get_run(tx, &actor_node.run_id)?;
        let actor_node = authorize_write(
            tx,
            state_dir,
            Some(actor_id),
            args.attempt,
            &run,
            Some(&actor_node),
            WriteAction::ResourceCooldown,
        )?;

        let now_ms = db::now_epoch_ms();
        let until_ms = match parsed_time {
            ParsedCooldownTime::Until(parsed) => {
                if parsed <= now_ms {
                    return Err(VlvError::usage(
                        format!(
                            "--until timestamp {:?} must be in the future; pass a future RFC3339 timestamp with timezone or use --for <DURATION>",
                            args.until.as_deref().unwrap_or("")
                        ),
                        json!({"argument": "--until", "value": args.until}),
                    ));
                }
                parsed
            }
            ParsedCooldownTime::For(delta) => now_ms.checked_add(delta).ok_or_else(|| {
                VlvError::usage(
                    "cooldown duration overflows timestamp range",
                    json!({"argument": "--for", "value": args.for_duration}),
                )
            })?,
        };
        if !(0..=db::MAX_RFC3339_EPOCH_MS).contains(&until_ms) {
            return Err(VlvError::usage(
                "cooldown timestamp exceeds supported RFC3339 range (year 0000..=9999 UTC)",
                json!({
                    "until": args.until,
                    "for": args.for_duration,
                    "max_until": "9999-12-31T23:59:59.999Z",
                }),
            ));
        }
        let until_str = db::format_epoch_ms_rfc3339(until_ms);
        let now_str = db::format_epoch_ms_rfc3339(now_ms);
        let remaining_ms = (until_ms - now_ms).max(0);

        let pool = load_pool_state(tx, &run.id)?;
        let (scope_type, scope_id, affected) =
            resolve_cooldown_scope(&pool, &run.id, &args.target, args.scope)?;

        tx.execute(
            "INSERT INTO resource_cooldowns(run_id, scope_type, scope_id, health_state, cooldown_until,
                                            reason, evidence, actor_node_id, updated_at)
             VALUES (?1, ?2, ?3, 'cooldown', ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(run_id, scope_type, scope_id) DO UPDATE SET
                 health_state = 'cooldown',
                 cooldown_until = excluded.cooldown_until,
                 reason = excluded.reason,
                 evidence = excluded.evidence,
                 actor_node_id = excluded.actor_node_id,
                 updated_at = excluded.updated_at",
            params![
                run.id,
                scope_type,
                scope_id,
                until_str,
                args.reason,
                args.evidence,
                actor_node.id,
                now_str
            ],
        )?;

        let event_data = json!({
            "scope_type": scope_type,
            "scope_id": scope_id,
            "cooldown_until": until_str,
            "remaining_ms": remaining_ms,
            "reason": args.reason,
            "evidence": args.evidence,
            "affected_resources": affected,
        });
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&actor_node.id),
            "resource_cooldown",
            Some(&actor_node.id),
            &event_data,
            &now_str,
        )?;

        Ok(output(
            "resource cooldown",
            json!({
                "run_id": run.id,
                "scope_type": scope_type,
                "scope_id": scope_id,
                "health_state": "cooldown",
                "cooldown_until": until_str,
                "remaining_ms": remaining_ms,
                "reason": args.reason,
                "evidence": args.evidence,
                "affected_resources": affected,
                "event_seq": event_seq,
            }),
        ))
    })
}

fn resolve_recover_scope(
    pool: &PoolState,
    run_id: &str,
    target: &str,
    scope: CooldownScope,
    now_ms: i64,
) -> Result<(String, String, Vec<String>), VlvError> {
    if scope == CooldownScope::Auto {
        if let Some(res) = pool.resources.get(target) {
            let specificity = |st: &str| match st {
                "resource" => 0u8,
                "quota_group" => 1u8,
                "provider" => 2u8,
                _ => 3u8,
            };
            if let Some(cd) = pool
                .cooldowns
                .iter()
                .filter(|cd| resource_matches_scope(res, &cd.scope_type, &cd.scope_id))
                .min_by_key(|cd| (now_ms >= cd.cooldown_until_ms, specificity(&cd.scope_type)))
            {
                let affected: Vec<String> = pool
                    .resources
                    .values()
                    .filter(|r| resource_matches_scope(r, &cd.scope_type, &cd.scope_id))
                    .map(|r| r.resource_id.clone())
                    .collect();
                return Ok((cd.scope_type.clone(), cd.scope_id.clone(), affected));
            }
        }
    }
    resolve_cooldown_scope(pool, run_id, target, scope)
}

pub fn cmd_recover(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceRecoverArgs,
) -> Result<CommandOutput, VlvError> {
    let actor_id = require_actor(actor, "resource recover")?;
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let actor_node = db::get_node(tx, actor_id)?;
        let run = db::get_run(tx, &actor_node.run_id)?;
        let actor_node = authorize_write(
            tx,
            state_dir,
            Some(actor_id),
            args.attempt,
            &run,
            Some(&actor_node),
            WriteAction::ResourceRecover,
        )?;

        let now_ms = db::now_epoch_ms();
        let pool = load_pool_state(tx, &run.id)?;
        let (scope_type, scope_id, affected) =
            resolve_recover_scope(&pool, &run.id, &args.target, args.scope, now_ms)?;

        let existing = pool
            .cooldowns
            .iter()
            .find(|cd| cd.scope_type == scope_type && cd.scope_id == scope_id);
        let Some(cd) = existing else {
            return Ok(output(
                "resource recover",
                json!({
                    "run_id": run.id,
                    "scope_type": scope_type,
                    "scope_id": scope_id,
                    "health_state": "available",
                    "already_available": true,
                    "affected_resources": affected,
                }),
            ));
        };

        let now_str = db::format_epoch_ms_rfc3339(now_ms);
        let is_unexpired = now_ms < cd.cooldown_until_ms;
        if is_unexpired && actor_node.id != run.root_node_id {
            return Err(VlvError::rule_rejected(
                RuleCode::GuardrailViolation,
                format!(
                    "actor {} cannot clear unexpired cooldown on {}:{} (remaining {} ms); wait until {} for probing or have root {} override",
                    actor_node.id,
                    scope_type,
                    scope_id,
                    (cd.cooldown_until_ms - now_ms).max(0),
                    cd.cooldown_until,
                    run.root_node_id
                ),
                json!({
                    "actor_id": actor_node.id,
                    "root_node_id": run.root_node_id,
                    "scope_type": scope_type,
                    "scope_id": scope_id,
                    "cooldown_until": cd.cooldown_until,
                    "remaining_ms": (cd.cooldown_until_ms - now_ms).max(0),
                }),
            ));
        }

        let cleared_from = if is_unexpired { "cooldown" } else { "probing" };
        tx.execute(
            "DELETE FROM resource_cooldowns WHERE run_id = ?1 AND scope_type = ?2 AND scope_id = ?3",
            params![run.id, scope_type, scope_id],
        )?;

        let event_data = json!({
            "scope_type": scope_type,
            "scope_id": scope_id,
            "cleared_from": cleared_from,
            "reason": args.reason,
            "affected_resources": affected,
        });
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&actor_node.id),
            "resource_recovered",
            Some(&actor_node.id),
            &event_data,
            &now_str,
        )?;

        Ok(output(
            "resource recover",
            json!({
                "run_id": run.id,
                "scope_type": scope_type,
                "scope_id": scope_id,
                "health_state": "available",
                "cleared_from": cleared_from,
                "already_available": false,
                "affected_resources": affected,
                "event_seq": event_seq,
            }),
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{mpsc, Arc},
        thread,
        time::Duration,
    };

    use super::*;
    use crate::model::{AskArgs, CancelArgs, InitArgs, ResumeArgs, SpawnArgs};

    struct UnitEnv {
        dir: tempfile::TempDir,
        run_id: String,
        root: String,
        policy_path: PathBuf,
    }

    impl UnitEnv {
        fn new(policy: &Value) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let init = crate::ops::lifecycle::cmd_init(
                dir.path(),
                InitArgs {
                    goal: Some("unit wait test".into()),
                    workspace: Some(dir.path().to_path_buf()),
                    budget: Default::default(),
                    notify: None,
                    new_run: false,
                    contract: None,
                },
            )
            .unwrap();
            let run_id = init.data["run_id"].as_str().unwrap().to_owned();
            let root = init.data["node_id"].as_str().unwrap().to_owned();
            let policy_path = dir.path().join("policy.json");
            let env = Self {
                dir,
                run_id,
                root,
                policy_path,
            };
            env.set_policy(policy);
            env
        }

        fn state_dir(&self) -> &Path {
            self.dir.path()
        }

        fn set_policy(&self, policy: &Value) {
            std::fs::write(&self.policy_path, policy.to_string()).unwrap();
            cmd_set(
                self.state_dir(),
                Some(&self.root),
                ResourceSetArgs {
                    file: self.policy_path.clone(),
                    run: None,
                    reset_health: false,
                    attempt: None,
                },
            )
            .unwrap();
        }

        fn spawn(&self, parent: &str, goal: &str) -> String {
            let out = crate::ops::lifecycle::cmd_spawn(
                self.state_dir(),
                Some(&self.root),
                SpawnArgs {
                    parent: parent.to_owned(),
                    goal: Some(goal.to_owned()),
                    scope: None,
                    acceptance: None,
                    budget: Default::default(),
                    contract: None,
                    after: Vec::new(),
                    key: None,
                    attempt: None,
                },
            )
            .unwrap();
            out.data["node_id"].as_str().unwrap().to_owned()
        }

        fn resume(&self, node: &str) -> u64 {
            let out = crate::ops::lifecycle::cmd_resume(
                self.state_dir(),
                Some(node),
                ResumeArgs {
                    node: node.to_owned(),
                    attempt: Some(0),
                    notes_limit: 10,
                },
            )
            .unwrap();
            out.data["attempt"].as_u64().unwrap()
        }

        fn acquire(&self, holder: &str, resources: &[&str]) -> Result<CommandOutput, VlvError> {
            cmd_acquire(
                self.state_dir(),
                Some(&self.root),
                ResourceAcquireArgs {
                    resources: resources.iter().map(|s| (*s).to_owned()).collect(),
                    for_node: Some(holder.to_owned()),
                    wait: false,
                    attempt: None,
                },
            )
        }

        fn release(&self, holder: &str, resources: &[&str]) {
            cmd_release(
                self.state_dir(),
                Some(&self.root),
                ResourceReleaseArgs {
                    resources: resources.iter().map(|s| (*s).to_owned()).collect(),
                    all: false,
                    for_node: Some(holder.to_owned()),
                    attempt: None,
                },
            )
            .unwrap();
        }

        fn cooldown(&self, target: &str, duration: &str) {
            cmd_cooldown(
                self.state_dir(),
                Some(&self.root),
                ResourceCooldownArgs {
                    target: target.to_owned(),
                    scope: CooldownScope::Auto,
                    until: None,
                    for_duration: Some(duration.to_owned()),
                    reason: "test cooldown".into(),
                    evidence: None,
                    attempt: None,
                },
            )
            .unwrap();
        }

        fn recover(&self, target: &str) {
            cmd_recover(
                self.state_dir(),
                Some(&self.root),
                ResourceRecoverArgs {
                    target: target.to_owned(),
                    scope: CooldownScope::Auto,
                    reason: None,
                    attempt: None,
                },
            )
            .unwrap();
        }

        fn expire_cooldowns(&self) {
            let conn = Connection::open(self.dir.path().join("villv.db")).unwrap();
            conn.execute(
                "UPDATE resource_cooldowns SET cooldown_until = '2020-01-01T00:00:00.000Z' WHERE run_id = ?1",
                [&self.run_id],
            )
            .unwrap();
        }

        fn lease_rows(&self, holder: &str) -> Vec<String> {
            let conn = Connection::open(self.dir.path().join("villv.db")).unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT resource_id FROM resource_leases WHERE holder_node_id = ?1 ORDER BY resource_id",
                )
                .unwrap();
            stmt.query_map([holder], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }

        fn lease_count(&self) -> usize {
            let conn = Connection::open(self.dir.path().join("villv.db")).unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM resource_leases WHERE run_id = ?1",
                [&self.run_id],
                |row| row.get(0),
            )
            .unwrap()
        }

        fn cooldown_health_state(&self) -> Vec<String> {
            let conn = Connection::open(self.dir.path().join("villv.db")).unwrap();
            let mut stmt = conn
                .prepare("SELECT health_state FROM resource_cooldowns WHERE run_id = ?1")
                .unwrap();
            stmt.query_map([&self.run_id], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }
    }

    fn unit_policy() -> Value {
        json!({
            "providers": {
                "provider-a": {},
                "provider-b": {}
            },
            "resources": {
                "heavy-build": { "capacity": 1 },
                "slot-a": { "provider": "provider-a", "capacity": 1 },
                "model-a": {
                    "provider": "provider-a",
                    "model": "model-a",
                    "quota_group": "qg-a",
                    "tier": "strong",
                    "capacity": 1
                },
                "model-a2": {
                    "provider": "provider-a",
                    "model": "model-a2",
                    "quota_group": "qg-a",
                    "tier": "strong",
                    "capacity": 1
                },
                "model-b": {
                    "provider": "provider-b",
                    "model": "model-b",
                    "quota_group": "qg-b",
                    "tier": "strong",
                    "capacity": 1
                }
            },
            "roles": {
                "worker": {
                    "min_tier": "strong",
                    "prefer": [["model-a"]],
                    "on_exhausted": "pause_wait"
                },
                "worker_fallback": {
                    "min_tier": "strong",
                    "prefer": [["model-a"], ["model-b"]],
                    "on_exhausted": "pause_wait"
                },
                "worker_escalate": {
                    "min_tier": "strong",
                    "prefer": [["model-a"]],
                    "on_exhausted": "escalate"
                },
                "worker_a2": {
                    "min_tier": "strong",
                    "prefer": [["model-a2"]],
                    "on_exhausted": "escalate"
                }
            }
        })
    }

    fn test_runner(timeout_ms: u64, poll_ms: u64) -> WaitRunner {
        WaitRunner {
            timeout: Duration::from_millis(timeout_ms),
            poll_interval: Duration::from_millis(poll_ms),
            seams: WaitSeams::default(),
        }
    }

    fn controllable_hook() -> (
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
        Arc<dyn Fn() + Send + Sync>,
    ) {
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
        let proceed_rx = std::sync::Mutex::new(proceed_rx);
        let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            entered_tx.send(()).unwrap();
            proceed_rx.lock().unwrap().recv().unwrap();
        });
        (entered_rx, proceed_tx, hook)
    }

    fn acquire_args(holder: &str, resources: &[&str]) -> ResourceAcquireArgs {
        ResourceAcquireArgs {
            resources: resources.iter().map(|s| (*s).to_owned()).collect(),
            for_node: Some(holder.to_owned()),
            wait: true,
            attempt: None,
        }
    }

    fn select_args(role: &str, holder: &str, also: &[&str]) -> ResourceSelectArgs {
        ResourceSelectArgs {
            role: role.to_owned(),
            exclude: Vec::new(),
            exclude_model: Vec::new(),
            acquire: true,
            for_node: Some(holder.to_owned()),
            also: also.iter().map(|s| (*s).to_owned()).collect(),
            wait: true,
            run: None,
            attempt: None,
        }
    }

    fn immediate_args(role: &str, holder: &str, also: &[&str]) -> ResourceSelectArgs {
        ResourceSelectArgs {
            wait: false,
            ..select_args(role, holder, also)
        }
    }

    fn preview_args(role: &str) -> ResourceSelectArgs {
        ResourceSelectArgs {
            acquire: false,
            for_node: None,
            wait: false,
            ..select_args(role, "", &[])
        }
    }

    fn spawn_acquire_wait(
        env: &UnitEnv,
        holder: String,
        resources: Vec<String>,
        attempt: Option<u64>,
        runner: WaitRunner,
    ) -> thread::JoinHandle<Result<CommandOutput, VlvError>> {
        let dir = env.state_dir().to_path_buf();
        let root = env.root.clone();
        thread::spawn(move || {
            acquire_wait(
                &dir,
                &root,
                ResourceAcquireArgs {
                    resources,
                    for_node: Some(holder),
                    wait: true,
                    attempt,
                },
                &runner,
            )
        })
    }

    fn spawn_select_wait(
        env: &UnitEnv,
        role: &str,
        holder: String,
        also: &[&str],
        runner: WaitRunner,
    ) -> thread::JoinHandle<Result<CommandOutput, VlvError>> {
        let dir = env.state_dir().to_path_buf();
        let root = env.root.clone();
        let args = select_args(role, &holder, also);
        thread::spawn(move || select_wait(&dir, &root, args, &runner))
    }

    fn synthetic_pool(until_ms: i64) -> PoolState {
        let mut resources = BTreeMap::new();
        resources.insert(
            "res".to_owned(),
            ResourceRow {
                resource_id: "res".to_owned(),
                provider_id: None,
                model: None,
                model_id: None,
                cost_factor: 1.0,
                quota_group: None,
                tier: None,
                quota_class: None,
                capacity: 1,
                role_filter_mode: ResourceFilterMode::None,
                role_patterns: Vec::new(),
                options: json!({}),
                updated_at: String::new(),
            },
        );
        PoolState {
            tier_order: DEFAULT_TIER_ORDER.iter().map(|s| (*s).to_owned()).collect(),
            quota_groups: BTreeMap::new(),
            providers: BTreeMap::new(),
            resources,
            cooldowns: vec![CooldownRow {
                scope_type: "resource".into(),
                scope_id: "res".into(),
                health_state: "cooldown".into(),
                cooldown_until: db::format_epoch_ms_rfc3339(until_ms),
                cooldown_until_ms: until_ms,
                reason: "test".into(),
                evidence: None,
                actor_node_id: "actor".into(),
                updated_at: String::new(),
            }],
            roles: BTreeMap::new(),
            leases: Vec::new(),
        }
    }

    #[test]
    fn busy_acquire_wait_acquires_after_release() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&blocker, &["heavy-build"]).unwrap();

        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(2000, 10);
        runner.seams.before_sleep = Some(hook);
        let handle = spawn_acquire_wait(
            &env,
            waiter.clone(),
            vec!["heavy-build".into()],
            None,
            runner,
        );
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("confirmed blocked preflight");
        assert!(env.lease_rows(&waiter).is_empty());
        env.release(&blocker, &["heavy-build"]);
        proceed_tx.send(()).unwrap();

        let out = handle
            .join()
            .unwrap()
            .expect("waiter acquires after release");
        assert_eq!(out.command, "resource acquire");
        assert_eq!(out.data["holder_node_id"], waiter);
        assert_eq!(out.data["leases"].as_array().unwrap().len(), 1);
        assert!(out.data["waited_ms"].is_u64());
        assert_eq!(env.lease_rows(&waiter), vec!["heavy-build".to_owned()]);
    }

    #[test]
    fn atomic_select_also_wait_writes_zero_partial_leases() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&blocker, &["model-a", "heavy-build"]).unwrap();

        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(3000, 10);
        runner.seams.before_sleep = Some(hook);
        let handle = spawn_select_wait(&env, "worker", waiter.clone(), &["heavy-build"], runner);

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first blocked probe");
        assert!(env.lease_rows(&waiter).is_empty());
        env.release(&blocker, &["model-a"]);
        proceed_tx.send(()).unwrap();

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("second blocked probe on --also");
        assert!(
            env.lease_rows(&waiter).is_empty(),
            "no partial primary lease may be written while --also is blocked"
        );
        env.release(&blocker, &["heavy-build"]);
        proceed_tx.send(()).unwrap();

        let out = handle.join().unwrap().expect("acquires both atomically");
        assert_eq!(out.data["selected"]["resource_id"], "model-a");
        assert_eq!(out.data["leases"].as_array().unwrap().len(), 2);
        assert!(out.data["waited_ms"].is_u64());
        assert_eq!(
            env.lease_rows(&waiter),
            vec!["heavy-build".to_owned(), "model-a".to_owned()]
        );
        assert!(env.lease_rows(&blocker).is_empty());
    }

    #[test]
    fn late_release_past_cutoff_does_not_launch_retry_for_acquire() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&blocker, &["heavy-build"]).unwrap();

        let timeout_ms = 120;
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(timeout_ms, 10);
        runner.seams.before_sleep = Some(hook);
        let handle = spawn_acquire_wait(
            &env,
            waiter.clone(),
            vec!["heavy-build".into()],
            None,
            runner,
        );
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("blocked probe before sleep");
        // Hold strictly past the monotonic deadline, release the slot inside the
        // sleep-step hook, then let the waiter return through the post-sleep guard.
        thread::sleep(Duration::from_millis(timeout_ms + 180));
        env.release(&blocker, &["heavy-build"]);
        proceed_tx.send(()).unwrap();

        let err = handle
            .join()
            .unwrap()
            .expect_err("post-cutoff late release must not be acquired");
        assert_eq!(err.code(), "CAPACITY_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= timeout_ms);
        assert!(env.lease_rows(&waiter).is_empty());
    }

    #[test]
    fn late_release_past_cutoff_does_not_launch_retry_for_select() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&blocker, &["model-a"]).unwrap();

        let timeout_ms = 120;
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(timeout_ms, 10);
        runner.seams.before_sleep = Some(hook);
        let handle = spawn_select_wait(&env, "worker_escalate", waiter.clone(), &[], runner);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("blocked select probe before sleep");
        thread::sleep(Duration::from_millis(timeout_ms + 180));
        env.release(&blocker, &["model-a"]);
        proceed_tx.send(()).unwrap();

        let err = handle
            .join()
            .unwrap()
            .expect_err("post-cutoff late release must not be acquired");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= timeout_ms);
        assert!(env.lease_rows(&waiter).is_empty());
    }

    #[test]
    fn mid_wait_invalidation_stops_without_writing_leases() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        env.acquire(&blocker, &["heavy-build"]).unwrap();

        // (i) non-root actor opens an ask -> NOT_READY
        let actor = env.spawn(&env.root.clone(), "asking actor");
        let actor_attempt = env.resume(&actor);
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(2000, 10);
        runner.seams.before_sleep = Some(hook);
        let dir = env.state_dir().to_path_buf();
        let actor_clone = actor.clone();
        let handle = thread::spawn(move || {
            acquire_wait(
                &dir,
                &actor_clone,
                ResourceAcquireArgs {
                    resources: vec!["heavy-build".into()],
                    for_node: Some(actor_clone.clone()),
                    wait: true,
                    attempt: Some(actor_attempt),
                },
                &runner,
            )
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        crate::ops::collab::cmd_ask(
            env.state_dir(),
            Some(&actor),
            AskArgs {
                node: actor.clone(),
                question: "blocked?".into(),
                options: Vec::new(),
                context_refs: Vec::new(),
                attempt: Some(actor_attempt),
            },
        )
        .unwrap();
        proceed_tx.send(()).unwrap();
        let err = handle.join().unwrap().expect_err("open ask blocks acquire");
        assert_eq!(err.code(), "NOT_READY");
        assert!(env.lease_rows(&actor).is_empty());

        // (ii) actor attempt reclaimed via resume -> CONFLICT
        let reclaimed = env.spawn(&env.root.clone(), "reclaimed actor");
        let reclaimed_attempt = env.resume(&reclaimed);
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(2000, 10);
        runner.seams.before_sleep = Some(hook);
        let dir = env.state_dir().to_path_buf();
        let reclaimed_clone = reclaimed.clone();
        let handle = thread::spawn(move || {
            acquire_wait(
                &dir,
                &reclaimed_clone,
                ResourceAcquireArgs {
                    resources: vec!["heavy-build".into()],
                    for_node: Some(reclaimed_clone.clone()),
                    wait: true,
                    attempt: Some(reclaimed_attempt),
                },
                &runner,
            )
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        crate::ops::lifecycle::cmd_resume(
            env.state_dir(),
            Some(&reclaimed),
            ResumeArgs {
                node: reclaimed.clone(),
                attempt: Some(reclaimed_attempt),
                notes_limit: 10,
            },
        )
        .unwrap();
        proceed_tx.send(()).unwrap();
        let err = handle
            .join()
            .unwrap()
            .expect_err("reclaimed attempt conflicts");
        assert_eq!(err.code(), "CONFLICT");
        assert!(env.lease_rows(&reclaimed).is_empty());

        // (iii) holder cancelled -> INVALID_STATUS
        let cancelled = env.spawn(&env.root.clone(), "cancelled holder");
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(2000, 10);
        runner.seams.before_sleep = Some(hook);
        let handle = spawn_acquire_wait(
            &env,
            cancelled.clone(),
            vec!["heavy-build".into()],
            None,
            runner,
        );
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        crate::ops::execution::cmd_cancel(
            env.state_dir(),
            Some(&env.root),
            CancelArgs {
                node: cancelled.clone(),
                attempt: None,
                reason: Some("aborted".into()),
            },
        )
        .unwrap();
        proceed_tx.send(()).unwrap();
        let err = handle
            .join()
            .unwrap()
            .expect_err("cancelled holder rejected");
        assert_eq!(err.code(), "INVALID_STATUS");
        assert!(env.lease_rows(&cancelled).is_empty());
    }

    #[test]
    fn policy_replacement_between_preflight_and_write_tx_rejects_select() {
        let env = UnitEnv::new(&unit_policy());
        let waiter = env.spawn(&env.root.clone(), "waiter");
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(2000, 10);
        runner.seams.before_write = Some(hook);
        let handle = spawn_select_wait(&env, "worker", waiter.clone(), &[], runner);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("Ready preflight observed before write tx");
        let mut disabled = unit_policy();
        disabled["providers"]["provider-a"]["disabled"] = json!(true);
        env.set_policy(&disabled);
        proceed_tx.send(()).unwrap();

        let err = handle
            .join()
            .unwrap()
            .expect_err("fresh write-tx policy rejects disabled provider");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert!(details.get("wait_timed_out").is_none());
        assert!(details["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["resource_id"] == "model-a" && s["reason"] == "provider_disabled"));
        assert!(env.lease_rows(&waiter).is_empty());
    }

    #[test]
    fn cooldown_fractional_ms_boundary() {
        let now_ms = 1_700_000_000_000i64;
        let rerun = |until_ms: i64, remaining: Duration, waited_any: bool, is_select: bool| {
            let pool = synthetic_pool(until_ms);
            evaluate_bundle(
                Path::new("."),
                &pool,
                "run1",
                "holder",
                "actor",
                &["res".to_owned()],
                now_ms,
                remaining,
                waited_any,
                is_select,
            )
        };

        // R3-M1: 1 ms cooldown remaining vs 750 µs monotonic budget must classify as waitable.
        match rerun(now_ms + 1, Duration::from_micros(750), false, false) {
            BundleStatus::Waitable(waitable) => {
                let (error, earliest_cooldown_until_ms) = waitable.into_sleep_parts();
                assert_eq!(error.code(), "RESOURCE_COOLDOWN");
                assert_eq!(earliest_cooldown_until_ms, Some(now_ms + 1));
            }
            _ => panic!("fractional remaining_wait must round up to admit 1ms cooldown"),
        }
        match rerun(now_ms + 1, Duration::from_millis(1), false, true) {
            BundleStatus::Waitable(waitable) => {
                let (error, _) = waitable.into_sleep_parts();
                assert_eq!(error.code(), "RESOURCE_EXHAUSTED");
            }
            _ => panic!("exact millisecond boundary must stay waitable"),
        }
        assert!(matches!(
            rerun(now_ms + 1, Duration::ZERO, false, false),
            BundleStatus::Fatal(blockers) if blockers[0].error.code() == "RESOURCE_COOLDOWN"
        ));

        // While remaining wait budget is positive, a long cooldown fails fast without wait_timed_out.
        let until_long = now_ms + 3_600_000;
        match rerun(until_long, Duration::from_millis(150), false, false) {
            BundleStatus::Fatal(blockers) => {
                let error = first_fatal_error(blockers);
                assert_eq!(error.code(), "RESOURCE_COOLDOWN");
                assert!(error.details().unwrap().get("wait_timed_out").is_none());
            }
            _ => panic!("long cooldown with positive budget must be fatal"),
        }
    }

    #[test]
    fn admitted_retry_zero_budget_long_cooldown_times_out_without_leases() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&blocker, &["model-a"]).unwrap();

        let timeout_ms = 500;
        let (sleep_entered_rx, sleep_proceed_tx, sleep_hook) = controllable_hook();
        let (write_entered_rx, write_proceed_tx, write_hook) = controllable_hook();
        let mut runner = test_runner(timeout_ms, 10);
        runner.seams.before_sleep = Some(sleep_hook);
        runner.seams.before_write = Some(write_hook);
        let handle = spawn_acquire_wait(&env, waiter.clone(), vec!["model-a".into()], None, runner);

        sleep_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("initial capacity wait reaches sleep hook");
        env.release(&blocker, &["model-a"]);
        sleep_proceed_tx.send(()).unwrap();

        write_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("admitted retry reaches before_write hook");
        env.cooldown("model-a", "1h");
        thread::sleep(Duration::from_millis(timeout_ms + 200));
        write_proceed_tx.send(()).unwrap();

        let err = handle
            .join()
            .unwrap()
            .expect_err("zero-budget live cooldown on admitted retry times out");
        assert_eq!(err.code(), "RESOURCE_COOLDOWN");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= timeout_ms);
        assert_eq!(env.lease_count(), 0);
    }

    #[test]
    fn select_wait_conflict_only_requires_no_independent_fatal_blocker() {
        let env = UnitEnv::new(&unit_policy());
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&waiter, &["model-a"]).unwrap();
        env.cooldown("heavy-build", "1h");

        // (a) held primary + --also in 1h cooldown -> RESOURCE_EXHAUSTED naming --also.
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &waiter, &["heavy-build"]),
            &test_runner(2000, 10),
        )
        .expect_err("independent fatal blocker beats holder conflict");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert!(details.get("wait_timed_out").is_none());
        assert_eq!(details["blocked_by"], "heavy-build");
        assert_eq!(details["reason"], "cooldown");
        assert!(details["cooldown_until"].is_string());
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "cooldown");
        assert_eq!(skipped[0]["blocked_by"], "heavy-build");
        assert_eq!(env.lease_rows(&waiter), vec!["model-a".to_owned()]);

        // Primary available + --also in 1h cooldown keeps blocked_by/cooldown diagnostics.
        env.release(&waiter, &["model-a"]);
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &waiter, &["heavy-build"]),
            &test_runner(2000, 10),
        )
        .expect_err("also cooldown fails fast");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["blocked_by"], "heavy-build");
        assert_eq!(details["reason"], "cooldown");
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "cooldown");
        assert_eq!(skipped[0]["blocked_by"], "heavy-build");
        assert!(skipped[0]["cooldown_until"].is_string());
        assert!(skipped[0]["remaining_ms"].is_i64());
        assert_eq!(env.lease_count(), 0);

        // (b) held primary + available --also -> CONFLICT.
        env.acquire(&waiter, &["model-a"]).unwrap();
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &waiter, &["slot-a"]),
            &test_runner(2000, 10),
        )
        .expect_err("holder conflict only yields CONFLICT");
        assert_eq!(err.code(), "CONFLICT");
        let details = err.details().unwrap();
        assert!(details.get("wait_timed_out").is_none());
        assert_eq!(details["resource_id"], "model-a");
        assert_eq!(details["holder_node_id"], waiter);
        assert_eq!(env.lease_rows(&waiter), vec!["model-a".to_owned()]);

        // Simultaneous fatal cooldowns preserve primary in skipped[] and --also at top level.
        env.release(&waiter, &["model-a"]);
        env.cooldown("model-a", "2h");
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &waiter, &["heavy-build"]),
            &test_runner(2000, 10),
        )
        .expect_err("simultaneous cooldowns fail fast");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["blocked_by"], "heavy-build");
        assert_eq!(details["reason"], "cooldown");
        assert!(details["next_cooldown_expiry"].is_string());
        assert!(details.get("also_blockers").is_none());
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "cooldown");
        assert!(skipped[0]["cooldown_until"].is_string());
        assert_ne!(skipped[0]["cooldown_until"], details["cooldown_until"]);
        assert_eq!(env.lease_count(), 0);
    }

    #[test]
    fn select_wait_timeout_carries_also_blocker_and_holder_details() {
        let env = UnitEnv::new(&unit_policy());
        let primary_holder = env.spawn(&env.root.clone(), "primary holder");
        let also_holder = env.spawn(&env.root.clone(), "also holder");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&primary_holder, &["model-a"]).unwrap();
        env.acquire(&also_holder, &["heavy-build"]).unwrap();

        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &waiter, &["heavy-build"]),
            &test_runner(150, 20),
        )
        .expect_err("both primary and --also held times out");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= 150);
        assert_eq!(details["blocked_by"], "heavy-build");
        assert_eq!(details["reason"], "capacity_exhausted");
        assert!(details.get("also_blockers").is_none());
        let holders: Vec<&str> = details["holders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(
            holders.contains(&primary_holder.as_str()) && holders.contains(&also_holder.as_str()),
            "holders must include both blockers: {holders:?}"
        );
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "capacity_exhausted");
        let skipped_holders: Vec<&str> = skipped[0]["holders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(
            skipped_holders.contains(&primary_holder.as_str())
                && skipped_holders.contains(&also_holder.as_str())
        );
        assert!(env.lease_rows(&waiter).is_empty());

        // Ready primary + blocked --also carries blocked_by and holder on timeout.
        env.release(&primary_holder, &["model-a"]);
        let waiter2 = env.spawn(&env.root.clone(), "waiter2");
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &waiter2, &["heavy-build"]),
            &test_runner(150, 20),
        )
        .expect_err("blocked --also times out");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert_eq!(details["blocked_by"], "heavy-build");
        assert_eq!(details["reason"], "capacity_exhausted");
        assert_eq!(details["holders"], json!([also_holder]));
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "capacity_exhausted");
        assert_eq!(skipped[0]["blocked_by"], "heavy-build");
        assert_eq!(skipped[0]["holders"], json!([also_holder]));
        assert!(env.lease_rows(&waiter2).is_empty());
    }

    #[test]
    fn busy_timeout_reports_wait_fields_holders_and_zero_leases() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.acquire(&blocker, &["heavy-build"]).unwrap();

        let err = acquire_wait(
            env.state_dir(),
            &env.root,
            acquire_args(&waiter, &["heavy-build"]),
            &test_runner(150, 20),
        )
        .expect_err("busy acquire times out");
        assert_eq!(err.code(), "CAPACITY_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= 150);
        assert_eq!(details["holders"], json!([blocker]));
        assert!(env.lease_rows(&waiter).is_empty());

        // Escalate role still waits on transient capacity and reports timeout.
        let waiter2 = env.spawn(&env.root.clone(), "waiter2");
        env.acquire(&blocker, &["model-a"]).unwrap();
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker_escalate", &waiter2, &[]),
            &test_runner(150, 20),
        )
        .expect_err("busy escalate select times out");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= 150);
        assert_eq!(details["on_exhausted"], "escalate");
        assert_eq!(details["holders"], json!([blocker]));
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "capacity_exhausted");
        assert_eq!(skipped[0]["holders"], json!([blocker]));
        assert!(env.lease_rows(&waiter2).is_empty());
    }

    #[test]
    fn probing_scope_holders_are_reported_across_sibling_resources() {
        let env = UnitEnv::new(&unit_policy());
        let blocker = env.spawn(&env.root.clone(), "blocker");
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.cooldown("provider-a", "30m");
        env.expire_cooldowns();
        env.acquire(&blocker, &["model-a"]).unwrap();

        let err = acquire_wait(
            env.state_dir(),
            &env.root,
            acquire_args(&waiter, &["model-a2"]),
            &test_runner(150, 20),
        )
        .expect_err("sibling probing lease blocks acquire");
        assert_eq!(err.code(), "CAPACITY_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert_eq!(details["holders"], json!([blocker]));
        assert!(env.lease_rows(&waiter).is_empty());

        let waiter2 = env.spawn(&env.root.clone(), "waiter2");
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker_a2", &waiter2, &[]),
            &test_runner(150, 20),
        )
        .expect_err("sibling probing lease blocks select");
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert_eq!(details["holders"], json!([blocker]));
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["reason"], "probing_busy");
        assert_eq!(skipped[0]["holders"], json!([blocker]));
        assert!(env.lease_rows(&waiter2).is_empty());
    }

    #[test]
    fn shared_probing_scope_bundle_fails_fast_and_falls_back() {
        let env = UnitEnv::new(&unit_policy());
        env.cooldown("provider-a", "30m");
        env.expire_cooldowns();

        // (i) primary a + distinct --also slot-a share the probing scope: fail fast,
        // even with on_exhausted: escalate, and write zero leases.
        let holder = env.spawn(&env.root.clone(), "holder");
        let started = Instant::now();
        let err = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker_escalate", &holder, &["slot-a"]),
            &test_runner(5000, 50),
        )
        .expect_err("shared probing scope bundle is fatal");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(err.code(), "RESOURCE_EXHAUSTED");
        let details = err.details().unwrap();
        assert!(details.get("wait_timed_out").is_none());
        assert_eq!(details["blocked_by"], "slot-a");
        assert_eq!(details["resource_id"], "slot-a");
        assert_eq!(details["scope_type"], "provider");
        assert_eq!(details["scope_id"], "provider-a");
        let skipped = details["skipped"].as_array().unwrap();
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "scope_conflict");
        assert_eq!(skipped[0]["blocked_by"], "slot-a");
        assert_eq!(skipped[0]["scope_type"], "provider");
        assert_eq!(skipped[0]["scope_id"], "provider-a");
        assert!(env.lease_rows(&holder).is_empty());

        // (iii) same ID as primary and --also deduplicates and acquires one lease.
        let dedup_holder = env.spawn(&env.root.clone(), "dedup holder");
        let out = select_wait(
            env.state_dir(),
            &env.root,
            select_args("worker", &dedup_holder, &["model-a"]),
            &test_runner(5000, 50),
        )
        .expect("deduplicated primary+also succeeds");
        assert_eq!(out.data["leases"].as_array().unwrap().len(), 1);
        assert_eq!(out.data["skipped"], json!([]));
        assert_eq!(env.lease_rows(&dedup_holder), vec!["model-a".to_owned()]);
        env.release(&dedup_holder, &["model-a"]);

        // (ii) compatible alternative b selected/waited on [b, slot] when slot-a clears.
        let slot_holder = env.spawn(&env.root.clone(), "slot holder");
        let waiter = env.spawn(&env.root.clone(), "fallback waiter");
        env.acquire(&slot_holder, &["slot-a"]).unwrap();
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(3000, 10);
        runner.seams.before_sleep = Some(hook);
        let handle =
            spawn_select_wait(&env, "worker_fallback", waiter.clone(), &["slot-a"], runner);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("compatible fallback waits on slot-a");
        assert!(env.lease_rows(&waiter).is_empty());
        env.release(&slot_holder, &["slot-a"]);
        proceed_tx.send(()).unwrap();

        let out = handle.join().unwrap().expect("fallback acquires [b, slot]");
        assert_eq!(out.data["selected"]["resource_id"], "model-b");
        assert_eq!(out.data["leases"].as_array().unwrap().len(), 2);
        let skipped = out.data["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0]["resource_id"], "model-a");
        assert_eq!(skipped[0]["reason"], "scope_conflict");
        assert_eq!(skipped[0]["blocked_by"], "slot-a");
        assert_eq!(
            env.lease_rows(&waiter),
            vec!["model-b".to_owned(), "slot-a".to_owned()]
        );
    }

    #[test]
    fn short_cooldown_expiry_acquires_in_probing_after_blocked_probe() {
        let env = UnitEnv::new(&unit_policy());
        let waiter = env.spawn(&env.root.clone(), "waiter");
        env.cooldown("model-a", "2s");

        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(4000, 10);
        runner.seams.before_sleep = Some(hook);
        let handle = spawn_acquire_wait(&env, waiter.clone(), vec!["model-a".into()], None, runner);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("cooldown observed as waitable preflight");
        assert!(env.lease_rows(&waiter).is_empty());
        env.expire_cooldowns();
        proceed_tx.send(()).unwrap();

        let out = handle
            .join()
            .unwrap()
            .expect("acquires once cooldown expires");
        assert_eq!(out.data["leases"].as_array().unwrap().len(), 1);
        assert_eq!(env.lease_rows(&waiter), vec!["model-a".to_owned()]);
        assert_eq!(env.cooldown_health_state(), vec!["probing".to_owned()]);
    }

    #[test]
    fn glob_matching_handles_wildcards() {
        assert!(glob_match("*heavy*", "model-heavy-5"));
        assert!(glob_match("model-?", "model-x"));
        assert!(!glob_match("model-?", "model-xy"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exact2"));
    }

    #[test]
    fn duration_parser_validates_composite_and_rejects_bad_inputs() {
        assert_eq!(parse_duration_ms("90s").unwrap(), 90_000);
        assert_eq!(parse_duration_ms("30m").unwrap(), 1_800_000);
        assert_eq!(
            parse_duration_ms("2h22m").unwrap(),
            (2 * 3600 + 22 * 60) * 1000
        );
        assert_eq!(parse_duration_ms("1d12h").unwrap(), 36 * 3_600_000);
        for bad in ["", "0s", "-5m", "1h2h", "abc", "10", "10x", " 5m"] {
            assert_eq!(
                parse_duration_ms(bad).unwrap_err().code(),
                "USAGE_ERROR",
                "expected USAGE_ERROR for {bad:?}"
            );
        }
    }

    #[test]
    fn rfc3339_parser_round_trips_and_handles_offsets() {
        let now_ms = db::now_epoch_ms();
        let formatted = db::format_epoch_ms_rfc3339(now_ms);
        assert_eq!(db::parse_rfc3339_epoch_ms(&formatted).unwrap(), now_ms);

        let utc = db::parse_rfc3339_epoch_ms("2026-12-23T10:00:00Z").unwrap();
        let plus8 = db::parse_rfc3339_epoch_ms("2026-12-23T18:00:00+08:00").unwrap();
        assert_eq!(utc, plus8);
        assert!(db::parse_rfc3339_epoch_ms("2026-12-23T10:00:00").is_err());
        assert!(db::parse_rfc3339_epoch_ms("2026-02-29T10:00:00Z").is_err());
    }

    #[test]
    fn weighted_interval_math_is_exact_and_extreme_safe() {
        // High-53-bit conversion: low bits discarded, full range stays in [0, 1).
        assert_eq!(random_unit_interval(0), 0.0);
        assert_eq!(random_unit_interval(1), 0.0);
        assert_eq!(
            random_unit_interval((1u64 << 11) as i64),
            1.0 / ((1u64 << 53) as f64)
        );
        assert_eq!(random_unit_interval(i64::MIN), 0.5);
        assert_eq!(random_unit_interval(-1), 1.0 - 1.0 / ((1u64 << 53) as f64));

        let pick = |entries: &[(f64, f64)], raw: i64| {
            pick_weighted_interval(&normalized_pool_weights(entries), random_unit_interval(raw))
        };
        // Exact raw value for a dyadic draw fraction.
        let raw_for = |u: f64| -> i64 { (((u * ((1u64 << 53) as f64)) as u64) << 11) as i64 };

        // Equal weights normalize to exactly [1, 1]: the 0.5 boundary is exact.
        let entries = [(1.0, 1.0), (1.0, 1.0)];
        assert_eq!(pick(&entries, raw_for(0.0)), 0);
        assert_eq!(pick(&entries, raw_for(0.5).wrapping_sub(1)), 0);
        assert_eq!(pick(&entries, raw_for(0.5)), 1);
        assert_eq!(pick(&entries, -1), 1);

        // 1:3 weights put the boundary near 0.25 (log/exp rounding tolerance).
        let entries = [(1.0, 1.0), (3.0, 1.0)];
        assert_eq!(pick(&entries, raw_for(0.2)), 0);
        assert_eq!(pick(&entries, raw_for(0.3)), 1);

        // Cost factor divides weight: 1/1 vs 3/3 behaves as 1:1, not 1:3.
        let entries = [(1.0, 1.0), (3.0, 3.0)];
        assert_eq!(pick(&entries, raw_for(0.4)), 0);
        assert_eq!(pick(&entries, raw_for(0.6)), 1);
        // 6/2 vs 1/1 behaves as 3:1 (boundary near 0.75).
        let entries = [(6.0, 2.0), (1.0, 1.0)];
        assert_eq!(pick(&entries, raw_for(0.7)), 0);
        assert_eq!(pick(&entries, raw_for(0.8)), 1);

        // Extreme valid weights neither overflow nor all underflow.
        let extreme = [(f64::MAX, 1.0), (f64::MIN_POSITIVE, 1.0)];
        for raw in [0, 1, -1, i64::MIN, i64::MAX] {
            assert_eq!(pick(&extreme, raw), 0);
        }
        let extreme_cost = [(1.0, f64::MAX), (1.0, f64::MIN_POSITIVE)];
        for raw in [0, -1, i64::MIN] {
            assert_eq!(pick(&extreme_cost, raw), 1);
        }
        let mixed = [(1e-300, 1e300), (1e300, 1e-300), (1.0, 1.0)];
        assert_eq!(pick(&mixed, 0), 1);
        assert_eq!(pick(&mixed, -1), 1);

        // Rounding fallback: a target at the total returns the last positive
        // weight; underflowed zero-weight entries are never picked.
        assert_eq!(pick_weighted_interval(&[1.0, 1.0], 1.0), 1);
        assert_eq!(pick_weighted_interval(&[0.0, 1.0, 0.0], 0.0), 1);
        assert_eq!(pick_weighted_interval(&[0.0, 1.0, 0.0], 0.999), 1);
    }

    #[test]
    fn first_ready_group_precludes_later_groups() {
        let mut policy = unit_policy();
        policy["roles"]["worker"]["prefer"] = json!([["model-a"], ["model-b"]]);
        let env = UnitEnv::new(&policy);
        env.cooldown("model-b", "1h");
        let out = cmd_select(env.state_dir(), Some(&env.root), preview_args("worker")).unwrap();
        assert_eq!(out.data["selected"]["resource_id"], "model-a");
        assert_eq!(out.data["skipped"], json!([]));

        env.recover("model-b");
        let holder = env.spawn(&env.root.clone(), "holder");
        env.acquire(&holder, &["model-a"]).unwrap();
        let out = cmd_select(env.state_dir(), Some(&env.root), preview_args("worker")).unwrap();
        assert_eq!(out.data["selected"]["resource_id"], "model-b");
        assert_eq!(
            out.data["skipped"],
            json!([{"resource_id": "model-a", "reason": "capacity_exhausted"}])
        );
    }

    #[test]
    fn ungrouped_resource_id_matching_group_name_stays_separate_pool() {
        let policy = json!({
            "quota_groups": {"shared": {"weight": 9}},
            "resources": {
                "shared": {"cost_factor": 1e300, "capacity": 1},
                "member": {"quota_group": "shared", "cost_factor": 1e-300, "capacity": 1}
            },
            "roles": {"worker": {"prefer": [["shared", "member"]]}}
        });
        let env = UnitEnv::new(&policy);
        // The ratio rounds the ungrouped pool's weight to zero. Treating its ID
        // as the quota group key would incorrectly hide the second candidate.
        let out = cmd_select(env.state_dir(), Some(&env.root), preview_args("worker")).unwrap();
        assert_eq!(out.data["selected"]["resource_id"], "member");
        assert_eq!(out.data["skipped"], json!([]));
    }

    #[test]
    fn immediate_bundle_fallback_records_scope_conflict() {
        // scope_conflict between primary and --also in a shared probing scope.
        let env = UnitEnv::new(&unit_policy());
        env.cooldown("provider-a", "30m");
        env.expire_cooldowns();
        let holder = env.spawn(&env.root.clone(), "holder");
        let out = cmd_select(
            env.state_dir(),
            Some(&env.root),
            immediate_args("worker_fallback", &holder, &["slot-a"]),
        )
        .unwrap();
        assert_eq!(out.data["selected"]["resource_id"], "model-b");
        assert_eq!(
            out.data["skipped"],
            json!([{
                "resource_id": "model-a", "reason": "scope_conflict", "blocked_by": "slot-a",
                "scope_type": "provider", "scope_id": "provider-a"
            }])
        );
        assert_eq!(
            env.lease_rows(&holder),
            vec!["model-b".to_owned(), "slot-a".to_owned()]
        );
    }

    #[test]
    fn wait_write_tx_reevaluates_and_writes_only_the_drawn_bundle() {
        let policy = json!({
            "resources": {
                "alpha": {"quota_group": "ga", "capacity": 1},
                "beta": {"quota_group": "gb", "capacity": 1}
            },
            "roles": {"worker": {"prefer": [["alpha", "beta"]]}}
        });
        let env = UnitEnv::new(&policy);
        let waiter = env.spawn(&env.root.clone(), "waiter");
        let (entered_rx, proceed_tx, hook) = controllable_hook();
        let mut runner = test_runner(3000, 10);
        runner.seams.before_write = Some(hook);
        let handle = spawn_select_wait(&env, "worker", waiter.clone(), &[], runner);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("ready preflight observed before write");
        // A competing holder takes alpha between preflight and write: the fresh
        // write-tx evaluation must select beta without any earlier reservation.
        env.acquire(&env.root.clone(), &["alpha"]).unwrap();
        proceed_tx.send(()).unwrap();
        let out = handle
            .join()
            .unwrap()
            .expect("write tx selects the remaining representative");
        assert_eq!(out.data["selected"]["resource_id"], "beta");
        assert_eq!(
            out.data["skipped"],
            json!([{"resource_id": "alpha", "reason": "capacity_exhausted",
                    "holders": [env.root]}])
        );
        assert_eq!(out.data["leases"].as_array().unwrap().len(), 1);
        assert_eq!(env.lease_rows(&waiter), vec!["beta".to_owned()]);
        assert_eq!(env.lease_count(), 2);

        // Fresh wait with two ready pools writes exactly the drawn pool's lease.
        let env2 = UnitEnv::new(&policy);
        let w2 = env2.spawn(&env2.root.clone(), "w2");
        let out = select_wait(
            env2.state_dir(),
            &env2.root,
            select_args("worker", &w2, &[]),
            &test_runner(2000, 10),
        )
        .unwrap();
        let rid = out.data["selected"]["resource_id"].as_str().unwrap();
        assert!(rid == "alpha" || rid == "beta", "unexpected {rid}");
        assert_eq!(env2.lease_rows(&w2), vec![rid.to_owned()]);
    }
}
