use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};

use super::{check_run_scope, output, read_json, required_text};
use crate::{
    db,
    error::{RuleCode, VlvError},
    guardrail::{authorize_write, require_status, WriteAction},
    model::{
        CooldownScope, NodeStatus, OnExhausted, ResourceAcquireArgs, ResourceCooldownArgs,
        ResourceFilterMode, ResourceHealth, ResourcePolicyInput, ResourceRecoverArgs,
        ResourceReleaseArgs, ResourceSelectArgs, ResourceSetArgs, ResourceStatusArgs,
        DEFAULT_PROVIDER_PRIORITY,
    },
    protocol::{format_command, shell_quote_arg, CommandOutput},
};

pub const DEFAULT_TIER_ORDER: &[&str] = &["light", "standard", "strong"];

#[derive(Debug, Clone)]
pub(crate) struct ProviderRow {
    pub provider_id: String,
    pub disabled: bool,
    pub priority: i32,
    pub filter_mode: ResourceFilterMode,
    pub patterns: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ResourceRow {
    pub resource_id: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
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
    pub prefer: Vec<String>,
    pub recommended_effort: Option<String>,
    pub allow_scarce: bool,
    pub heterogeneous: bool,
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
    let tier_order_raw: Option<String> = conn
        .query_row(
            "SELECT tier_order_json FROM runs WHERE id = ?1",
            [run_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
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

    let mut providers = BTreeMap::new();
    for row in db::query(
        conn,
        "SELECT provider_id, disabled, priority, filter_mode, patterns_json, updated_at
         FROM resource_providers WHERE run_id = ?1 ORDER BY priority, provider_id",
        [run_id],
        |r| {
            let mode_str: String = r.get("filter_mode")?;
            let filter_mode = mode_str.parse::<ResourceFilterMode>().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(ProviderRow {
                provider_id: r.get("provider_id")?,
                disabled: r.get::<_, i64>("disabled")? != 0,
                priority: r.get("priority")?,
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
        "SELECT resource_id, provider_id, model, quota_group, tier, quota_class, capacity,
                role_filter_mode, role_patterns_json, options_json, updated_at
         FROM resources WHERE run_id = ?1 ORDER BY resource_id",
        [run_id],
        |r| {
            let mode_str: String = r.get("role_filter_mode")?;
            let role_filter_mode = mode_str.parse::<ResourceFilterMode>().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(ResourceRow {
                resource_id: r.get("resource_id")?,
                provider_id: r.get("provider_id")?,
                model: r.get("model")?,
                quota_group: r.get("quota_group")?,
                tier: r.get("tier")?,
                quota_class: r.get("quota_class")?,
                capacity: r.get("capacity")?,
                role_filter_mode,
                role_patterns: db::json_column(r, "role_patterns_json")?,
                options: db::json_column(r, "options_json")?,
                updated_at: r.get("updated_at")?,
            })
        },
    )? {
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
    for row in db::query(
        conn,
        "SELECT role_name, min_tier, prefer_json, recommended_effort, allow_scarce, heterogeneous, on_exhausted, updated_at
         FROM resource_roles WHERE run_id = ?1 ORDER BY role_name",
        [run_id],
        |r| {
            let on_ex_str: String = r.get("on_exhausted")?;
            let on_exhausted = on_ex_str.parse::<OnExhausted>().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(RoleRow {
                role_name: r.get("role_name")?,
                min_tier: r.get("min_tier")?,
                prefer: db::json_column(r, "prefer_json")?,
                recommended_effort: r.get("recommended_effort")?,
                allow_scarce: r.get::<_, i64>("allow_scarce")? != 0,
                heterogeneous: r.get::<_, i64>("heterogeneous")? != 0,
                on_exhausted,
                updated_at: r.get("updated_at")?,
            })
        },
    )? {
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
                    format!("role {role_name:?} recommended_effort must be non-blank when specified"),
                    json!({"role_name": role_name, "field": "recommended_effort"}),
                ));
            }
        }
        for pref in &role.prefer {
            let matches_resource = input.resources.contains_key(pref);
            let matches_model = input
                .resources
                .values()
                .any(|r| r.model.as_deref() == Some(pref.as_str()));
            if !matches_resource && !matches_model {
                return Err(VlvError::usage(
                    format!(
                        "role {role_name:?} references unknown resource or model {pref:?} in prefer"
                    ),
                    json!({"role_name": role_name, "resource_id": pref}),
                ));
            }
        }
    }

    Ok(tier_order)
}

fn expand_role_prefer(pool: &PoolState, role: &RoleRow, now_ms: i64) -> Vec<String> {
    let mut expanded = Vec::new();
    let mut seen = HashSet::new();
    for pref in &role.prefer {
        if pool.resources.contains_key(pref) {
            if seen.insert(pref.clone()) {
                expanded.push(pref.clone());
            }
            continue;
        }
        let mut matched: Vec<(i32, std::cmp::Reverse<usize>, usize, std::cmp::Reverse<u32>, &str)> =
            pool.resources
                .values()
                .filter(|r| r.model.as_deref() == Some(pref.as_str()))
                .map(|r| {
                    let prio = r
                        .provider_id
                        .as_deref()
                        .and_then(|pid| pool.providers.get(pid))
                        .map_or(DEFAULT_PROVIDER_PRIORITY, |p| p.priority);
                    let eff = evaluate_resource(pool, r, now_ms);
                    (
                        prio,
                        std::cmp::Reverse(eff.available_slots),
                        eff.active_leases,
                        std::cmp::Reverse(r.capacity),
                        r.resource_id.as_str(),
                    )
                })
                .collect();
        if matched.is_empty() {
            if seen.insert(pref.clone()) {
                expanded.push(pref.clone());
            }
            continue;
        }
        matched.sort();
        for (_, _, _, _, rid) in matched {
            if seen.insert(rid.to_owned()) {
                expanded.push(rid.to_owned());
            }
        }
    }
    expanded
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
            "UPDATE runs SET tier_order_json = ?1 WHERE id = ?2",
            params![json!(tier_order).to_string(), run.id],
        )?;

        tx.execute("DELETE FROM resource_providers WHERE run_id = ?1", [&run.id])?;
        for (pid, p) in &policy.providers {
            let (mode, patterns) = if let Some(list) = &p.allowlist {
                (ResourceFilterMode::Allowlist, list.as_slice())
            } else if let Some(list) = &p.denylist {
                (ResourceFilterMode::Denylist, list.as_slice())
            } else {
                (ResourceFilterMode::None, &[][..])
            };
            tx.execute(
                "INSERT INTO resource_providers(run_id, provider_id, disabled, priority, filter_mode, patterns_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    run.id,
                    pid,
                    i64::from(p.disabled),
                    p.priority,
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
                "INSERT INTO resources(run_id, resource_id, provider_id, model, quota_group, tier, quota_class,
                                       capacity, role_filter_mode, role_patterns_json, options_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(run_id, resource_id) DO UPDATE SET
                     provider_id = excluded.provider_id,
                     model = excluded.model,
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
                                            allow_scarce, heterogeneous, on_exhausted, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    run.id,
                    role_name,
                    role.min_tier,
                    json!(role.prefer).to_string(),
                    role.recommended_effort,
                    i64::from(role.allow_scarce),
                    i64::from(role.heterogeneous),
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
            let should_clear = args.reset_health
                || !policy_retains_cooldown_scope(&policy, scope_type, scope_id);
            if !should_clear {
                continue;
            }
            cleared_cooldowns += tx.execute(
                "DELETE FROM resource_cooldowns WHERE run_id = ?1 AND scope_type = ?2 AND scope_id = ?3",
                params![run.id, scope_type, scope_id],
            )?;
            let is_unexpired = db::parse_rfc3339_epoch_ms(cooldown_until)
                .is_ok_and(|until_ms| now_ms < until_ms);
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
    let mut provider_list: Vec<&ProviderRow> = pool.providers.values().collect();
    provider_list.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.provider_id.cmp(&b.provider_id)));
    let providers: Vec<Value> = provider_list
        .into_iter()
        .map(|p| {
            json!({
                "provider_id": p.provider_id,
                "disabled": p.disabled,
                "priority": p.priority,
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
                "resolved_prefer": expand_role_prefer(&pool, r, now_ms),
                "recommended_effort": r.recommended_effort,
                "allow_scarce": r.allow_scarce,
                "heterogeneous": r.heterogeneous,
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
            "providers": providers,
            "resources": resources,
            "cooldowns": cooldowns,
            "roles": roles,
        }),
    ))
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
            return Err(VlvError::not_found(
                format!("resource {rid} does not exist in run {run_id}"),
                json!({"run_id": run_id, "resource_id": rid}),
            ));
        };
        if let Some(existing) = pool
            .leases
            .iter()
            .find(|l| l.resource_id == rid && l.holder_node_id == holder_id)
        {
            let release_cmd = format_command(
                state_dir,
                &format!(
                    "resource release {} --for {holder_id} --as {actor_id}",
                    shell_quote_arg(rid)
                ),
            );
            return Err(VlvError::conflict(
                format!(
                    "node {holder_id} already holds lease {} on resource {rid} (no new leases were acquired); retry without {rid} for any remaining resources, or run {release_cmd} (with --attempt <n> for non-root) first",
                    existing.lease_id
                ),
                json!({"resource_id": rid, "holder_node_id": holder_id, "lease_id": existing.lease_id}),
            ));
        }
        let eff = evaluate_resource(pool, res, now_ms);
        if eff.health == ResourceHealth::Cooldown {
            if is_select {
                return Err(VlvError::rule_rejected(
                    RuleCode::ResourceExhausted,
                    format!(
                        "cannot acquire additional resource {rid}: currently in cooldown until {}",
                        eff.cooldown_until.as_deref().unwrap_or("unknown")
                    ),
                    json!({
                        "blocked_by": rid,
                        "reason": "cooldown",
                        "cooldown_until": eff.cooldown_until,
                        "remaining_ms": eff.remaining_ms,
                    }),
                ));
            }
            return Err(VlvError::rule_rejected(
                RuleCode::ResourceCooldown,
                format!(
                    "resource {rid} is in cooldown until {} ({} ms remaining)",
                    eff.cooldown_until.as_deref().unwrap_or("unknown"),
                    eff.remaining_ms
                ),
                json!({
                    "resource_id": rid,
                    "cooldown_until": eff.cooldown_until,
                    "remaining_ms": eff.remaining_ms,
                }),
            ));
        }
        if eff.available_slots == 0 {
            let holders: Vec<&str> = pool
                .leases
                .iter()
                .filter(|l| l.resource_id == rid)
                .map(|l| l.holder_node_id.as_str())
                .collect();
            let status_hint = if eff.health == ResourceHealth::Probing {
                format_command(state_dir, &format!("resource status --run {run_id}"))
            } else {
                format_command(
                    state_dir,
                    &format!("resource status --run {run_id} --resource {}", shell_quote_arg(rid)),
                )
            };
            if is_select {
                return Err(VlvError::rule_rejected(
                    RuleCode::ResourceExhausted,
                    format!(
                        "cannot acquire additional resource {rid}: effective capacity {} is exhausted; inspect holders via {status_hint} and wait for active leases to finish",
                        eff.effective_capacity
                    ),
                    json!({
                        "blocked_by": rid,
                        "reason": if eff.health == ResourceHealth::Probing { "probing_busy" } else { "capacity_exhausted" },
                        "effective_capacity": eff.effective_capacity,
                        "holders": holders,
                    }),
                ));
            }
            return Err(VlvError::rule_rejected(
                RuleCode::CapacityExhausted,
                format!(
                    "resource {rid} has no available slots (effective_capacity={}, active_leases={}); inspect holders via {status_hint} and wait for active leases to finish",
                    eff.effective_capacity, eff.active_leases
                ),
                json!({
                    "resource_id": rid,
                    "effective_capacity": eff.effective_capacity,
                    "active_leases": eff.active_leases,
                    "holders": holders,
                }),
            ));
        }
        for scope in &eff.probing_scopes {
            let entry = probing_claims.entry(scope.clone()).or_default();
            if *entry >= 1 {
                let code = if is_select {
                    RuleCode::ResourceExhausted
                } else {
                    RuleCode::CapacityExhausted
                };
                let cli_scope = if scope.0 == "quota_group" {
                    "quota-group"
                } else {
                    scope.0.as_str()
                };
                let recover_cmd = format_command(
                    state_dir,
                    &format!(
                        "resource recover {} --scope {cli_scope} --as {actor_id}",
                        shell_quote_arg(&scope.1)
                    ),
                );
                return Err(VlvError::rule_rejected(
                    code,
                    format!(
                        "probing scope {}:{} allows at most 1 active lease across the scope (no leases were acquired); retry with at most 1 resource in this scope, and only after that probe succeeds run {recover_cmd} (with --attempt <n> for non-root)",
                        scope.0, scope.1
                    ),
                    json!({
                        "resource_id": rid,
                        "scope_type": scope.0,
                        "scope_id": scope.1,
                        "effective_capacity": 1,
                    }),
                ));
            }
            *entry += 1;
            probing_scopes_to_mark.insert(scope.clone());
        }
    }

    for (scope_type, scope_id) in probing_scopes_to_mark {
        tx.execute(
            "UPDATE resource_cooldowns SET health_state = 'probing', updated_at = ?1
             WHERE run_id = ?2 AND scope_type = ?3 AND scope_id = ?4 AND health_state = 'cooldown'",
            params![now_str, run_id, scope_type, scope_id],
        )?;
    }

    let mut created = Vec::with_capacity(deduped.len());
    for &rid in &deduped {
        let lease_id = db::next_id(tx, "lease")?;
        tx.execute(
            "INSERT INTO resource_leases(lease_id, run_id, resource_id, holder_node_id, holder_attempt,
                                         acquired_by_node_id, acquired_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                lease_id,
                run_id,
                rid,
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

fn evaluate_select<'a>(
    state_dir: &Path,
    pool: &'a PoolState,
    run_id: &str,
    role_name: &str,
    exclude: &[String],
    exclude_model: &[String],
    now_ms: i64,
) -> Result<(Option<&'a ResourceRow>, Vec<Value>, Option<String>, OnExhausted), VlvError> {
    let Some(role) = pool.roles.get(role_name) else {
        let status_cmd = format_command(state_dir, &format!("resource status --run {run_id}"));
        return Err(VlvError::not_found(
            format!("resource role {role_name:?} is not configured in run {run_id}; run {status_cmd} to list configured roles (or configure roles via resource set as root)"),
            json!({"run_id": run_id, "role_name": role_name}),
        ));
    };
    let tier_rank = |tier: &str| pool.tier_order.iter().position(|t| t == tier);
    let min_rank = role.min_tier.as_deref().and_then(tier_rank);
    let mut skipped = Vec::new();
    let mut next_expiry: Option<(i64, String)> = None;

    let resolved_prefer = expand_role_prefer(pool, role, now_ms);
    for pref_id in &resolved_prefer {
        let Some(res) = pool.resources.get(pref_id) else {
            skipped.push(json!({"resource_id": pref_id, "reason": "not_found"}));
            continue;
        };
        if let Some(reason) = provider_block_reason(pool, res) {
            skipped.push(json!({"resource_id": pref_id, "reason": reason}));
            continue;
        }
        if let Some(reason) = role_filter_block_reason(res, role_name) {
            skipped.push(json!({"resource_id": pref_id, "reason": reason}));
            continue;
        }
        if let Some(min_r) = min_rank {
            let res_r = res.tier.as_deref().and_then(tier_rank);
            if res_r.is_none_or(|r| r < min_r) {
                skipped.push(json!({"resource_id": pref_id, "reason": "below_min_tier"}));
                continue;
            }
        }
        if !role.allow_scarce && res.quota_class.as_deref() == Some("scarce") {
            skipped.push(json!({"resource_id": pref_id, "reason": "scarce_disallowed"}));
            continue;
        }
        if exclude.iter().any(|x| x == pref_id) {
            skipped.push(json!({"resource_id": pref_id, "reason": "excluded_resource"}));
            continue;
        }
        if let Some(model) = &res.model {
            if exclude_model.iter().any(|x| x == model) {
                skipped.push(json!({"resource_id": pref_id, "reason": "excluded_model"}));
                continue;
            }
        }
        let eff = evaluate_resource(pool, res, now_ms);
        if eff.health == ResourceHealth::Cooldown {
            if let Some(until_str) = &eff.cooldown_until {
                if let Ok(until_ms) = db::parse_rfc3339_epoch_ms(until_str) {
                    match &next_expiry {
                        Some((best_ms, _)) if *best_ms <= until_ms => {}
                        _ => next_expiry = Some((until_ms, until_str.clone())),
                    }
                }
            }
            skipped.push(json!({
                "resource_id": pref_id,
                "reason": "cooldown",
                "cooldown_until": eff.cooldown_until,
                "remaining_ms": eff.remaining_ms,
            }));
            continue;
        }
        if eff.available_slots == 0 {
            let reason = if eff.health == ResourceHealth::Probing {
                "probing_busy"
            } else {
                "capacity_exhausted"
            };
            skipped.push(json!({"resource_id": pref_id, "reason": reason}));
            continue;
        }
        return Ok((
            Some(res),
            skipped,
            next_expiry.map(|(_, s)| s),
            role.on_exhausted,
        ));
    }

    Ok((
        None,
        skipped,
        next_expiry.map(|(_, s)| s),
        role.on_exhausted,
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
                format!("resource role {:?} is not configured (schema v3); start a new v4 run in a fresh state directory via vlv --state <fresh_dir> init ... and configure roles with vlv resource set", args.role),
                json!({"run_id": run_id, "role_name": args.role}),
            ));
        }
        let pool = load_pool_state(&tx, &run_id)?;
        tx.commit()?;

        let now_ms = db::now_epoch_ms();
        let (selected, skipped, next_expiry, on_exhausted) = evaluate_select(
            state_dir,
            &pool,
            &run_id,
            &args.role,
            &args.exclude,
            &args.exclude_model,
            now_ms,
        )?;
        let Some(res) = selected else {
            return Err(VlvError::rule_rejected(
                RuleCode::ResourceExhausted,
                format!(
                    "no eligible available resource for role {:?} (on_exhausted: {}); inspect details.skipped and details.next_cooldown_expiry and honor on_exhausted rather than downgrading",
                    args.role,
                    on_exhausted.as_str()
                ),
                json!({
                    "role": args.role,
                    "on_exhausted": on_exhausted,
                    "next_cooldown_expiry": next_expiry,
                    "skipped": skipped,
                }),
            ));
        };
        let eff = evaluate_resource(&pool, res, now_ms);
        let recommended_effort = pool
            .roles
            .get(&args.role)
            .and_then(|r| r.recommended_effort.clone());
        return Ok(output(
            "resource select",
            json!({
                "run_id": run_id,
                "role": args.role,
                "recommended_effort": recommended_effort,
                "selected": {
                    "resource_id": res.resource_id,
                    "provider_id": res.provider_id,
                    "model": res.model,
                    "quota_group": res.quota_group,
                    "tier": res.tier,
                    "quota_class": res.quota_class,
                    "options": res.options,
                    "health": eff.health,
                    "effective_capacity": eff.effective_capacity,
                    "available_slots": eff.available_slots,
                },
                "acquired": false,
                "leases": [],
                "skipped": skipped,
            }),
        ));
    }

    let actor_id = require_actor(actor, "resource select --acquire")?;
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
        let (selected, skipped, next_expiry, on_exhausted) = evaluate_select(
            state_dir,
            &pool,
            &run.id,
            &args.role,
            &args.exclude,
            &args.exclude_model,
            now_ms,
        )?;
        let Some(res) = selected else {
            return Err(VlvError::rule_rejected(
                RuleCode::ResourceExhausted,
                format!(
                    "no eligible available resource for role {:?} (on_exhausted: {}); inspect details.skipped and details.next_cooldown_expiry and honor on_exhausted rather than downgrading",
                    args.role,
                    on_exhausted.as_str()
                ),
                json!({
                    "role": args.role,
                    "on_exhausted": on_exhausted,
                    "next_cooldown_expiry": next_expiry,
                    "skipped": skipped,
                }),
            ));
        };

        let mut to_acquire = vec![res.resource_id.clone()];
        to_acquire.extend(args.also.iter().cloned());
        let leases = acquire_leases_tx(
            tx,
            state_dir,
            &pool,
            &run.id,
            &holder.id,
            holder.attempt,
            &actor_node.id,
            &to_acquire,
            now_ms,
            &now_str,
            true,
        )
        .map_err(|mut err| {
            if let VlvError::RuleRejected {
                code: RuleCode::ResourceExhausted,
                details: Some(d),
                ..
            } = &mut err
            {
                d["role"] = json!(args.role);
                d["on_exhausted"] = json!(on_exhausted);
                d["next_cooldown_expiry"] = d.get("cooldown_until").cloned().unwrap_or(Value::Null);
                d["skipped"] = json!(skipped);
            }
            err
        })?;

        let eff = evaluate_resource(&pool, res, now_ms);
        let recommended_effort = pool
            .roles
            .get(&args.role)
            .and_then(|r| r.recommended_effort.clone());
        Ok(output(
            "resource select",
            json!({
                "run_id": run.id,
                "role": args.role,
                "recommended_effort": recommended_effort,
                "selected": {
                    "resource_id": res.resource_id,
                    "provider_id": res.provider_id,
                    "model": res.model,
                    "quota_group": res.quota_group,
                    "tier": res.tier,
                    "quota_class": res.quota_class,
                    "options": res.options,
                    "health": eff.health,
                    "effective_capacity": eff.effective_capacity,
                    "available_slots": eff.available_slots.saturating_sub(1),
                },
                "acquired": true,
                "holder_node_id": holder.id,
                "leases": leases,
                "skipped": skipped,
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
    use super::*;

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
        assert_eq!(parse_duration_ms("2h22m").unwrap(), (2 * 3600 + 22 * 60) * 1000);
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
}
