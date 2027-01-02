mod legacy;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
    time::{Duration, Instant},
};

use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde_json::{json, Value};

use super::{check_run_scope, output, read_json, required_text, warning};
use crate::{
    db::{self, LeaseKind, ResourceLease},
    error::{RuleCode, VlvError},
    guardrail::{authorize_write, require_status, WriteAction},
    model::{
        CooldownScope, HostOptionValue, HostOptions, NodeRecord, NodeStatus, OnExhausted,
        QuotaGroupInput, ResourceAcquireArgs, ResourceCooldownArgs, ResourceFilterMode,
        ResourceHealth, ResourcePolicyInput, ResourceRecoverArgs, ResourceReleaseArgs,
        ResourceSetArgs, ResourceStatusArgs, RolePolicyInput,
    },
    protocol::{format_command, CommandOutput},
};

pub const DEFAULT_TIER_ORDER: &[&str] = &["light", "standard", "strong"];
const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(250);

struct Route {
    quota_group: String,
    model_id: String,
    dispatch_model: String,
    tier: Option<String>,
    cost_factor: f64,
    scarce: bool,
    capacity: u32,
    role_filter_mode: ResourceFilterMode,
    role_patterns: Vec<String>,
    options: HostOptions,
}

struct Policy {
    tier_order: Vec<String>,
    quota_groups: BTreeMap<String, QuotaGroupInput>,
    routes: BTreeMap<String, Route>,
    slots: BTreeMap<String, u32>,
    roles: BTreeMap<String, RolePolicyInput>,
}

struct PoolState {
    policy: Policy,
    cooldowns: Vec<CooldownRow>,
    leases: Vec<ResourceLease>,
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

struct EffectiveResource<'a> {
    health: ResourceHealth,
    cooldown_until: Option<&'a str>,
    remaining_ms: i64,
    effective_capacity: u32,
    active_leases: usize,
    available_slots: usize,
    probing_scopes: Vec<&'a CooldownRow>,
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

fn policy_error(message: impl Into<String>) -> VlvError {
    VlvError::usage(message, json!({"input": "resource_policy"}))
}

fn positive_factor(value: f64, field: &str) -> Result<(), VlvError> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(policy_error(format!(
            "{field} must be finite and greater than zero"
        )))
    }
}

fn validate_tier(tier: Option<&str>, tiers: &[String], field: &str) -> Result<(), VlvError> {
    if let Some(tier) = tier {
        if !tiers.iter().any(|t| t == tier) {
            return Err(policy_error(format!(
                "{field} {tier:?} must be declared in tier_order"
            )));
        }
    }
    Ok(())
}

fn validate_effort_option(
    group: &QuotaGroupInput,
    options: &HostOptions,
    field: &str,
) -> Result<(), VlvError> {
    if let Some((key, value)) = group
        .effort_key
        .as_ref()
        .and_then(|key| options.get(key).map(|value| (key, value)))
    {
        if !matches!(value, HostOptionValue::String(text) if !text.trim().is_empty()) {
            return Err(policy_error(format!(
                "{field}[{key:?}] must be a non-blank string"
            )));
        }
    }
    Ok(())
}

impl TryFrom<ResourcePolicyInput> for Policy {
    type Error = VlvError;

    fn try_from(input: ResourcePolicyInput) -> Result<Self, Self::Error> {
        let tier_order = input.tier_order.unwrap_or_else(default_tiers);
        if tier_order.is_empty() {
            return Err(policy_error("tier_order must contain at least one tier"));
        }
        let mut tiers = HashSet::new();
        for tier in &tier_order {
            required_text(tier, "tier_order element")?;
            if !tiers.insert(tier) {
                return Err(policy_error(format!(
                    "tier_order contains duplicate tier {tier:?}"
                )));
            }
        }

        let mut providers = BTreeSet::new();
        for (id, group) in &input.quota_groups {
            required_text(id, "quota group ID")?;
            if id.contains('/') {
                return Err(policy_error(format!(
                    "quota group ID {id:?} cannot contain '/'"
                )));
            }
            if let Some(provider) = &group.provider {
                required_text(provider, "quota group provider")?;
                providers.insert(provider);
            }
            if let Some(key) = &group.effort_key {
                required_text(key, "quota group effort_key")?;
            }
            positive_factor(group.weight, &format!("quota group {id:?} weight"))?;
        }

        let mut routes = BTreeMap::new();
        let mut model_routes = BTreeMap::new();
        for (id, model) in input.models {
            required_text(&id, "model ID")?;
            validate_tier(model.tier.as_deref(), &tier_order, "model tier")?;
            positive_factor(model.cost_factor, &format!("model {id:?} cost_factor"))?;
            let (role_filter_mode, role_patterns) =
                match (model.allowed_roles, model.disallowed_roles) {
                    (Some(patterns), None) => (ResourceFilterMode::Allowlist, patterns),
                    (None, Some(patterns)) => (ResourceFilterMode::Denylist, patterns),
                    (None, None) => (ResourceFilterMode::None, Vec::new()),
                    (Some(_), Some(_)) => {
                        return Err(policy_error(format!(
                            "model {id:?} cannot set both allowed_roles and disallowed_roles"
                        )))
                    }
                };
            for pattern in &role_patterns {
                required_text(pattern, "model role pattern")?;
            }
            if model.routes.is_empty() {
                return Err(policy_error(format!(
                    "model {id:?} must declare at least one route"
                )));
            }
            let mut ids = Vec::new();
            for (quota_group, route) in model.routes {
                let route_id = format!("{quota_group}/{id}");
                let group = input.quota_groups.get(&quota_group).ok_or_else(|| {
                    policy_error(format!(
                        "route {route_id:?} refers to an undeclared quota group"
                    ))
                })?;
                if route.capacity == 0 {
                    return Err(policy_error(format!(
                        "route {route_id:?} capacity must be at least 1"
                    )));
                }
                let dispatch_model = route.dispatch_model.unwrap_or_else(|| id.clone());
                required_text(&dispatch_model, "route dispatch_model")?;
                let cost_factor = route.cost_factor.unwrap_or(model.cost_factor);
                if route.cost_factor.is_some() {
                    positive_factor(cost_factor, &format!("route {route_id:?} cost_factor"))?;
                }
                validate_effort_option(
                    group,
                    &route.options,
                    &format!("route {route_id:?} options"),
                )?;
                ids.push(route_id.clone());
                routes.insert(
                    route_id,
                    Route {
                        quota_group,
                        model_id: id.clone(),
                        dispatch_model,
                        tier: model.tier.clone(),
                        cost_factor,
                        scarce: route.scarce.unwrap_or(model.scarce),
                        capacity: route.capacity,
                        role_filter_mode,
                        role_patterns: role_patterns.clone(),
                        options: route.options,
                    },
                );
            }
            model_routes.insert(id, ids);
        }

        let mut slots = BTreeMap::new();
        for (id, slot) in input.slots {
            required_text(&id, "slot ID")?;
            if slot.capacity == 0 {
                return Err(policy_error(format!(
                    "slot {id:?} capacity must be at least 1"
                )));
            }
            slots.insert(id, slot.capacity);
        }

        let mut namespace = BTreeMap::new();
        for (kind, ids) in [
            ("route", routes.keys().collect::<Vec<_>>()),
            ("quota group", input.quota_groups.keys().collect()),
            ("provider", providers.into_iter().collect()),
            ("slot", slots.keys().collect()),
        ] {
            for id in ids {
                if let Some(existing) = namespace.insert(id, kind) {
                    return Err(policy_error(format!(
                        "{id:?} names both a {existing} and a {kind}"
                    )));
                }
            }
        }
        if let Some(id) = model_routes.keys().find(|id| routes.contains_key(*id)) {
            return Err(policy_error(format!("model ID {id:?} also names a route")));
        }
        let resolve = |token: &str| -> Option<&[String]> {
            model_routes.get(token).map(Vec::as_slice).or_else(|| {
                routes
                    .get_key_value(token)
                    .map(|(id, _)| std::slice::from_ref(id))
            })
        };

        let mut roles = input.roles;
        for (name, role) in &mut roles {
            required_text(name, "role name")?;
            validate_tier(role.min_tier.as_deref(), &tier_order, "role min_tier")?;
            if let Some(effort) = &role.recommended_effort {
                required_text(effort, "role recommended_effort")?;
            }
            if role.prefer.is_empty() || role.prefer.iter().any(Vec::is_empty) {
                return Err(policy_error(format!(
                    "role {name:?} must prefer non-empty groups of routes or models"
                )));
            }
            let mut seen = HashSet::new();
            for group in &mut role.prefer {
                let mut expanded = Vec::new();
                for token in group.iter() {
                    let ids = resolve(token).ok_or_else(|| {
                        policy_error(format!(
                            "role {name:?} prefers undeclared route or model {token:?}"
                        ))
                    })?;
                    for id in ids {
                        if !seen.insert(id) {
                            return Err(policy_error(format!(
                                "role {name:?} prefers route {id:?} more than once"
                            )));
                        }
                        expanded.push(id.clone());
                    }
                }
                *group = expanded;
            }
            for (token, options) in &role.overrides {
                let ids = resolve(token).ok_or_else(|| {
                    policy_error(format!(
                        "role {name:?} overrides undeclared route or model {token:?}"
                    ))
                })?;
                for id in ids {
                    let group = &input.quota_groups[&routes[id].quota_group];
                    validate_effort_option(
                        group,
                        options,
                        &format!("role {name:?} overrides for {token:?}"),
                    )?;
                }
            }
        }

        Ok(Self {
            tier_order,
            quota_groups: input.quota_groups,
            routes,
            slots,
            roles,
        })
    }
}

fn default_tiers() -> Vec<String> {
    DEFAULT_TIER_ORDER
        .iter()
        .map(|tier| (*tier).to_owned())
        .collect()
}

fn load_tier_order(conn: &Connection, run_id: &str) -> Result<Vec<String>, VlvError> {
    let tiers = conn.query_row(
        "SELECT tier_order_json FROM runs WHERE id = ?1",
        [run_id],
        |r| {
            if matches!(r.get_ref(0)?, rusqlite::types::ValueRef::Null) {
                Ok(None)
            } else {
                db::json_column(r, "tier_order_json").map(Some)
            }
        },
    )?;
    Ok(tiers.unwrap_or_else(default_tiers))
}

fn load_cooldowns(conn: &Connection, run_id: &str) -> Result<Vec<CooldownRow>, VlvError> {
    db::query(
        conn,
        "SELECT scope_type, scope_id, health_state, cooldown_until, reason, evidence, actor_node_id, updated_at
         FROM resource_cooldowns WHERE run_id = ?1 ORDER BY scope_type, scope_id",
        [run_id],
        |r| {
            let until: String = r.get("cooldown_until")?;
            let until_ms = db::parse_rfc3339_epoch_ms(&until).map_err(|msg| {
                rusqlite::Error::FromSqlConversionFailure(
                    3, rusqlite::types::Type::Text, Box::new(std::io::Error::other(msg)),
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
    )
}

fn enum_column<T>(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<T>
where
    T: std::str::FromStr<Err = VlvError>,
{
    let index = row.as_ref().column_index(name)?;
    row.get::<_, String>(index)?.parse().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn load_pool_state(conn: &Connection, run_id: &str) -> Result<PoolState, VlvError> {
    let quota_groups = db::query(
        conn,
        "SELECT quota_group, provider_id, weight, disabled, effort_key FROM resource_quota_groups WHERE run_id = ?1",
        [run_id],
        |r| Ok((r.get(0)?, QuotaGroupInput { provider: r.get(1)?, weight: r.get(2)?, disabled: r.get(3)?, effort_key: r.get(4)? })),
    )?.into_iter().collect();
    let routes = db::query(
        conn,
        "SELECT route_id, quota_group, model_id, dispatch_model, tier, cost_factor, scarce, capacity,
                role_filter_mode, role_patterns_json, options_json
         FROM resource_routes WHERE run_id = ?1",
        [run_id],
        |r| Ok((r.get(0)?, Route {
            quota_group: r.get(1)?, model_id: r.get(2)?, dispatch_model: r.get(3)?,
            tier: r.get(4)?, cost_factor: r.get(5)?, scarce: r.get(6)?, capacity: r.get(7)?,
            role_filter_mode: enum_column(r, "role_filter_mode")?,
            role_patterns: db::json_column(r, "role_patterns_json")?,
            options: db::json_column(r, "options_json")?,
        })),
    )?.into_iter().collect();
    let slots = db::query(
        conn,
        "SELECT slot_id, capacity FROM resource_slots WHERE run_id = ?1",
        [run_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?
    .into_iter()
    .collect();
    let roles = db::query(
        conn,
        "SELECT role_name, min_tier, prefer_json, recommended_effort, allow_scarce, overrides_json, on_exhausted
         FROM resource_roles WHERE run_id = ?1",
        [run_id],
        |r| Ok((r.get(0)?, RolePolicyInput {
            min_tier: r.get(1)?,
            prefer: db::json_column(r, "prefer_json")?,
            recommended_effort: r.get(3)?,
            allow_scarce: r.get(4)?,
            overrides: db::json_column(r, "overrides_json")?,
            on_exhausted: enum_column(r, "on_exhausted")?,
        })),
    )?.into_iter().collect();
    Ok(PoolState {
        policy: Policy {
            tier_order: load_tier_order(conn, run_id)?,
            quota_groups,
            routes,
            slots,
            roles,
        },
        cooldowns: load_cooldowns(conn, run_id)?,
        leases: db::resource_leases(conn, run_id, None)?,
    })
}

impl Policy {
    fn has_scope(&self, kind: &str, id: &str) -> bool {
        match kind {
            "route" => self.routes.contains_key(id),
            "quota_group" => self.quota_groups.contains_key(id),
            "provider" => self
                .quota_groups
                .values()
                .any(|group| group.provider.as_deref() == Some(id)),
            _ => unreachable!("v5 cooldown scope"),
        }
    }

    fn scope_matches(&self, route_id: &str, route: &Route, kind: &str, id: &str) -> bool {
        match kind {
            "route" => route_id == id,
            "quota_group" => route.quota_group == id,
            "provider" => self.quota_groups[&route.quota_group].provider.as_deref() == Some(id),
            _ => unreachable!("v5 cooldown scope"),
        }
    }

    fn affected_routes(&self, kind: &str, id: &str) -> Vec<&str> {
        self.routes
            .iter()
            .filter(|(route_id, route)| self.scope_matches(route_id, route, kind, id))
            .map(|(route_id, _)| route_id.as_str())
            .collect()
    }
}

pub fn cmd_set(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceSetArgs,
) -> Result<CommandOutput, VlvError> {
    let policy: Policy =
        read_json::<ResourcePolicyInput>(&args.file, "resource_policy")?.try_into()?;
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let actor_node = actor.map(|id| db::get_node(tx, id)).transpose()?;
        let run_id = match (&args.run, &actor_node) {
            (Some(id), _) => id.clone(),
            (None, Some(node)) => node.run_id.clone(),
            (None, None) => match db::list_run_roots(tx, false, None)?.as_slice() {
                [root] => root.run_id.clone(),
                _ => {
                    return Err(VlvError::usage(
                        "resource set requires --as <root_node_id>",
                        json!({"argument": "--as"}),
                    ))
                }
            },
        };
        let run = db::get_run(tx, &run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            None,
            WriteAction::ResourceSet,
        )?;
        let previous = load_pool_state(tx, &run_id)?;
        for lease in &previous.leases {
            let id = &lease.target_id;
            let kind = lease.kind.as_str();
            let retained = match lease.kind {
                LeaseKind::Route => policy.routes.contains_key(id),
                LeaseKind::Slot => policy.slots.contains_key(id),
            };
            if !retained {
                return Err(VlvError::conflict(
                    format!("cannot remove leased {kind} {id:?}; release its leases or finish their holder nodes first"),
                    json!({"run_id": run_id, "target_kind": kind, "target_id": id, "holder_node_id": lease.holder_node_id}),
                ));
            }
            if lease.kind == LeaseKind::Route {
                let old = &previous.policy.routes[id];
                let new = &policy.routes[id];
                let old_provider = &previous.policy.quota_groups[&old.quota_group].provider;
                let new_provider = &policy.quota_groups[&new.quota_group].provider;
                if old.dispatch_model != new.dispatch_model || old_provider != new_provider {
                    return Err(VlvError::conflict(
                        format!("cannot change provider or dispatch_model for leased route {id:?}; release its leases first"),
                        json!({"run_id": run_id, "target_kind": kind, "target_id": id, "holder_node_id": lease.holder_node_id}),
                    ));
                }
            }
        }

        let now_ms = db::now_epoch_ms();
        let now = db::format_epoch_ms_rfc3339(now_ms);
        tx.execute(
            "UPDATE runs SET tier_order_json = ?1 WHERE id = ?2",
            params![json!(policy.tier_order).to_string(), run_id],
        )?;
        for (id, group) in &policy.quota_groups {
            tx.execute(
                "INSERT INTO resource_quota_groups(run_id, quota_group, provider_id, weight, disabled, effort_key, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(run_id, quota_group) DO UPDATE SET provider_id = excluded.provider_id,
                   weight = excluded.weight, disabled = excluded.disabled, effort_key = excluded.effort_key,
                   updated_at = excluded.updated_at",
                params![run_id, id, group.provider, group.weight, group.disabled, group.effort_key, now],
            )?;
        }
        for (id, route) in &policy.routes {
            tx.execute(
                "INSERT INTO resource_routes(run_id, route_id, quota_group, model_id, dispatch_model, tier, cost_factor,
                                             scarce, capacity, role_filter_mode, role_patterns_json, options_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(run_id, route_id) DO UPDATE SET dispatch_model = excluded.dispatch_model,
                   tier = excluded.tier, cost_factor = excluded.cost_factor, scarce = excluded.scarce,
                   capacity = excluded.capacity, role_filter_mode = excluded.role_filter_mode,
                   role_patterns_json = excluded.role_patterns_json, options_json = excluded.options_json,
                   updated_at = excluded.updated_at",
                params![run_id, id, route.quota_group, route.model_id, route.dispatch_model, route.tier,
                    route.cost_factor, route.scarce, route.capacity, route.role_filter_mode.as_str(),
                    json!(route.role_patterns).to_string(), json!(route.options).to_string(), now],
            )?;
        }
        for (id, capacity) in &policy.slots {
            tx.execute(
                "INSERT INTO resource_slots(run_id, slot_id, capacity, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(run_id, slot_id) DO UPDATE SET capacity = excluded.capacity, updated_at = excluded.updated_at",
                params![run_id, id, capacity, now],
            )?;
        }
        for id in previous
            .policy
            .routes
            .keys()
            .filter(|id| !policy.routes.contains_key(*id))
        {
            tx.execute(
                "DELETE FROM resource_routes WHERE run_id = ?1 AND route_id = ?2",
                params![run_id, id],
            )?;
        }
        for id in previous
            .policy
            .slots
            .keys()
            .filter(|id| !policy.slots.contains_key(*id))
        {
            tx.execute(
                "DELETE FROM resource_slots WHERE run_id = ?1 AND slot_id = ?2",
                params![run_id, id],
            )?;
        }
        for id in previous
            .policy
            .quota_groups
            .keys()
            .filter(|id| !policy.quota_groups.contains_key(*id))
        {
            tx.execute(
                "DELETE FROM resource_quota_groups WHERE run_id = ?1 AND quota_group = ?2",
                params![run_id, id],
            )?;
        }
        tx.execute("DELETE FROM resource_roles WHERE run_id = ?1", [&run_id])?;
        for (name, role) in &policy.roles {
            tx.execute(
                "INSERT INTO resource_roles(run_id, role_name, min_tier, prefer_json, recommended_effort,
                                            allow_scarce, overrides_json, on_exhausted, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![run_id, name, role.min_tier, json!(role.prefer).to_string(), role.recommended_effort,
                    role.allow_scarce, json!(role.overrides).to_string(), role.on_exhausted.as_str(), now],
            )?;
        }

        let mut cleared = 0;
        for cd in &previous.cooldowns {
            if args.reset_health || !policy.has_scope(&cd.scope_type, &cd.scope_id) {
                cleared += tx.execute(
                    "DELETE FROM resource_cooldowns WHERE run_id = ?1 AND scope_type = ?2 AND scope_id = ?3",
                    params![run_id, cd.scope_type, cd.scope_id],
                )?;
                db::append_event(
                    tx,
                    &run_id,
                    Some(&actor.id),
                    "resource_recovered",
                    Some(&actor.id),
                    &json!({
                        "scope_type": cd.scope_type,
                        "scope_id": cd.scope_id,
                        "cleared_from": cooldown_health(cd, now_ms),
                        "reason": if args.reset_health { "reset_health" } else { "policy_removed" },
                        "affected_resources": previous.policy.affected_routes(&cd.scope_type, &cd.scope_id),
                    }),
                    &now,
                )?;
            }
        }
        let mut data = json!({
            "run_id": run_id, "tier_order": policy.tier_order,
            "quota_group_count": policy.quota_groups.len(), "route_count": policy.routes.len(),
            "slot_count": policy.slots.len(), "role_count": policy.roles.len(),
            "reset_health": args.reset_health, "cleared_cooldowns": cleared,
        });
        let seq = db::append_event(
            tx,
            &run_id,
            Some(&actor.id),
            "resource_policy_set",
            Some(&actor.id),
            &data,
            &now,
        )?;
        data["event_seq"] = json!(seq);
        Ok(output("resource set", data))
    })
}

fn evaluate_health<'a>(
    capacity: u32,
    active_leases: usize,
    cooldowns: impl Iterator<Item = &'a CooldownRow>,
    now_ms: i64,
    has_probe_holder: impl Fn(&CooldownRow) -> bool,
) -> EffectiveResource<'a> {
    let mut active_cooldown: Option<&CooldownRow> = None;
    let mut probing_scopes = Vec::new();
    for cd in cooldowns {
        if now_ms < cd.cooldown_until_ms {
            if active_cooldown.is_none_or(|old| cd.cooldown_until_ms > old.cooldown_until_ms) {
                active_cooldown = Some(cd);
            }
        } else {
            probing_scopes.push(cd);
        }
    }
    if let Some(cd) = active_cooldown {
        return EffectiveResource {
            health: ResourceHealth::Cooldown,
            cooldown_until: Some(&cd.cooldown_until),
            remaining_ms: cd.cooldown_until_ms - now_ms,
            effective_capacity: 0,
            active_leases,
            available_slots: 0,
            probing_scopes: Vec::new(),
        };
    }
    let probing = !probing_scopes.is_empty();
    let effective_capacity = if probing { 1 } else { capacity };
    let available_slots = if probing_scopes.iter().any(|cd| has_probe_holder(cd)) {
        0
    } else {
        (effective_capacity as usize).saturating_sub(active_leases)
    };
    EffectiveResource {
        health: if probing {
            ResourceHealth::Probing
        } else {
            ResourceHealth::Available
        },
        cooldown_until: None,
        remaining_ms: 0,
        effective_capacity,
        active_leases,
        available_slots,
        probing_scopes,
    }
}

impl PoolState {
    fn target_leases<'a>(
        &'a self,
        kind: LeaseKind,
        id: &'a str,
    ) -> impl Iterator<Item = &'a ResourceLease> {
        self.leases
            .iter()
            .filter(move |lease| lease.kind == kind && lease.target_id == id)
    }

    fn in_scope(&self, id: &str, route: &Route, cd: &CooldownRow) -> bool {
        self.policy
            .scope_matches(id, route, &cd.scope_type, &cd.scope_id)
    }

    fn lease_in_scope(&self, lease: &ResourceLease, cd: &CooldownRow) -> bool {
        lease.kind == LeaseKind::Route
            && self.in_scope(&lease.target_id, &self.policy.routes[&lease.target_id], cd)
    }

    fn evaluate_route(&self, id: &str, route: &Route, now_ms: i64) -> EffectiveResource<'_> {
        evaluate_health(
            route.capacity,
            self.target_leases(LeaseKind::Route, id).count(),
            self.cooldowns
                .iter()
                .filter(|cd| self.in_scope(id, route, cd)),
            now_ms,
            |cd| {
                self.leases
                    .iter()
                    .any(|lease| self.lease_in_scope(lease, cd))
            },
        )
    }

    fn blocking_holders<'a>(
        &'a self,
        id: &str,
        effect: &EffectiveResource<'_>,
    ) -> BTreeSet<&'a str> {
        self.leases
            .iter()
            .filter(|lease| {
                lease.kind == LeaseKind::Route
                    && (lease.target_id == id
                        || effect
                            .probing_scopes
                            .iter()
                            .any(|cd| self.lease_in_scope(lease, cd)))
            })
            .map(|lease| lease.holder_node_id.as_str())
            .collect()
    }

    fn route_json(
        &self,
        id: &str,
        route: &Route,
        effect: &EffectiveResource<'_>,
        acquired: bool,
    ) -> Value {
        json!({
            "route_id": id,
            "quota_group": route.quota_group,
            "provider_id": self.policy.quota_groups[&route.quota_group].provider,
            "model": route.dispatch_model,
            "model_id": route.model_id,
            "tier": route.tier,
            "cost_factor": route.cost_factor,
            "scarce": route.scarce,
            "options": route.options,
            "health": effect.health,
            "effective_capacity": effect.effective_capacity,
            "available_slots": effect.available_slots - usize::from(acquired),
        })
    }

    fn route_snapshot(&self, id: &str, route: &Route, now_ms: i64, holders: Vec<Value>) -> Value {
        let effect = self.evaluate_route(id, route, now_ms);
        let mut data = self.route_json(id, route, &effect, false);
        data["capacity"] = json!(route.capacity);
        data["active_leases"] = json!(effect.active_leases);
        data["cooldown_until"] = json!(effect.cooldown_until);
        data["remaining_ms"] = json!(effect.remaining_ms);
        data["disabled"] = json!(self.policy.quota_groups[&route.quota_group].disabled);
        data["holders"] = json!(holders);
        data
    }

    fn slot_snapshot(&self, id: &str, capacity: u32, holders: Vec<Value>) -> Value {
        let active = self.target_leases(LeaseKind::Slot, id).count();
        json!({
            "slot_id": id,
            "capacity": capacity,
            "active_leases": active,
            "available_slots": (capacity as usize).saturating_sub(active),
            "holders": holders,
        })
    }

    fn holders(&self, kind: LeaseKind, id: &str, node: Option<&str>) -> Vec<Value> {
        self.target_leases(kind, id)
            .filter(|lease| node.is_none_or(|id| lease.holder_node_id == id))
            .map(ResourceLease::json)
            .collect()
    }
}

fn cooldown_health(cd: &CooldownRow, now_ms: i64) -> ResourceHealth {
    if now_ms < cd.cooldown_until_ms {
        ResourceHealth::Cooldown
    } else {
        ResourceHealth::Probing
    }
}

fn cooldown_json(cd: &CooldownRow, now_ms: i64) -> Value {
    json!({
        "scope_type": cd.scope_type,
        "scope_id": cd.scope_id,
        "stored_state": cd.health_state,
        "effective_state": cooldown_health(cd, now_ms),
        "cooldown_until": cd.cooldown_until,
        "remaining_ms": (cd.cooldown_until_ms - now_ms).max(0),
        "reason": cd.reason,
        "evidence": cd.evidence,
        "actor_node_id": cd.actor_node_id,
        "updated_at": cd.updated_at,
    })
}

fn require_v5(version: i32, operation: &str) -> Result<(), VlvError> {
    if version < db::CURRENT_SCHEMA_VERSION {
        Err(VlvError::rule_rejected(
            RuleCode::UnsupportedSchemaVersion,
            format!("{operation} requires schema v5; use an existing v5 state directory or run vlv init in a fresh directory"),
            json!({"found_version": version, "supported_version": db::CURRENT_SCHEMA_VERSION}),
        ))
    } else {
        Ok(())
    }
}

fn missing_target(run_id: &str, kind: &str, id: &str) -> VlvError {
    VlvError::not_found(
        format!("{kind} {id:?} does not exist in run {run_id}"),
        json!({"run_id": run_id, "target_kind": kind, "target_id": id}),
    )
}

pub fn cmd_status(state_dir: &Path, args: ResourceStatusArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_readonly(state_dir)?;
    let version = db::db_schema_version(&conn)?;
    let typed_filters = args.route.is_some() || args.slot.is_some();
    if typed_filters {
        require_v5(version, "resource status --route/--slot")?;
    }
    let tx = conn.transaction()?;
    let run_id = resolve_readonly_run_id(&tx, args.run.as_deref(), args.node.as_deref())?;
    let now_ms = db::now_epoch_ms();
    let run_active_nodes = match &run_id {
        Some(id) => db::run_active_non_root_nodes(&tx, id)?,
        None => 0,
    };
    let data = match (run_id.as_deref(), version) {
        (Some(id), 4) => {
            legacy::load(&tx, id)?.status(id, run_active_nodes, args.node.as_deref(), now_ms)
        }
        (_, ..=4) => json!({
            "run_id": run_id, "run_active_nodes": run_active_nodes,
            "tier_order": DEFAULT_TIER_ORDER, "quota_groups": {}, "providers": [],
            "resources": [], "cooldowns": [], "roles": [],
        }),
        (None, _) => json!({
            "run_id": null, "run_active_nodes": 0, "tier_order": DEFAULT_TIER_ORDER,
            "quota_groups": {}, "routes": [], "slots": [], "roles": [], "cooldowns": [], "leases": [],
        }),
        (Some(id), _) => {
            let pool = load_pool_state(&tx, id)?;
            if let Some(route) = &args.route {
                if !pool.policy.routes.contains_key(route) {
                    return Err(missing_target(id, "route", route));
                }
            }
            if let Some(slot) = &args.slot {
                if !pool.policy.slots.contains_key(slot) {
                    return Err(missing_target(id, "slot", slot));
                }
            }
            let matches_target = |kind, id: &str| {
                !typed_filters
                    || match kind {
                        LeaseKind::Route => args.route.as_deref() == Some(id),
                        LeaseKind::Slot => args.slot.as_deref() == Some(id),
                    }
            };
            let node = args.node.as_deref();
            let routes: Vec<_> = pool
                .policy
                .routes
                .iter()
                .filter(|(id, _)| matches_target(LeaseKind::Route, id))
                .filter_map(|(id, route)| {
                    let holders = pool.holders(LeaseKind::Route, id, node);
                    (node.is_none() || !holders.is_empty())
                        .then(|| pool.route_snapshot(id, route, now_ms, holders))
                })
                .collect();
            let slots: Vec<_> = pool
                .policy
                .slots
                .iter()
                .filter(|(id, _)| matches_target(LeaseKind::Slot, id))
                .filter_map(|(id, &capacity)| {
                    let holders = pool.holders(LeaseKind::Slot, id, node);
                    (node.is_none() || !holders.is_empty())
                        .then(|| pool.slot_snapshot(id, capacity, holders))
                })
                .collect();
            let leases: Vec<_> = pool
                .leases
                .iter()
                .filter(|lease| {
                    matches_target(lease.kind, &lease.target_id)
                        && node.is_none_or(|id| lease.holder_node_id == id)
                })
                .map(ResourceLease::json)
                .collect();
            let roles: Vec<_> = pool
                .policy
                .roles
                .iter()
                .map(|(name, role)| {
                    let mut data = json!(role);
                    data["role_name"] = json!(name);
                    data
                })
                .collect();
            let cooldowns: Vec<_> = pool
                .cooldowns
                .iter()
                .map(|cd| cooldown_json(cd, now_ms))
                .collect();
            json!({
                "run_id": id, "run_active_nodes": run_active_nodes, "tier_order": pool.policy.tier_order,
                "quota_groups": pool.policy.quota_groups, "routes": routes, "slots": slots, "roles": roles,
                "cooldowns": cooldowns, "leases": leases,
            })
        }
    };
    tx.commit()?;
    Ok(output("resource status", data))
}

pub(super) struct TracePool(TracePoolContents);

enum TracePoolContents {
    Legacy(legacy::LegacyPool),
    Current(PoolState),
}

impl TracePool {
    pub(super) fn snapshot(&self, now_ms: i64) -> Vec<Value> {
        match &self.0 {
            TracePoolContents::Legacy(pool) => legacy::resource_snapshot_json(pool, now_ms, None),
            TracePoolContents::Current(pool) => pool
                .policy
                .routes
                .iter()
                .map(|(id, route)| {
                    let mut data = pool.route_snapshot(
                        id,
                        route,
                        now_ms,
                        pool.holders(LeaseKind::Route, id, None),
                    );
                    data["target_kind"] = json!("route");
                    data["target_id"] = json!(id);
                    data
                })
                .chain(pool.policy.slots.iter().map(|(id, &capacity)| {
                    let mut data =
                        pool.slot_snapshot(id, capacity, pool.holders(LeaseKind::Slot, id, None));
                    data["target_kind"] = json!("slot");
                    data["target_id"] = json!(id);
                    data
                }))
                .collect(),
        }
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        match &self.0 {
            TracePoolContents::Legacy(pool) => pool.counts(),
            TracePoolContents::Current(pool) => (pool.leases.len(), pool.cooldowns.len()),
        }
    }
}

pub(super) fn load_trace_pool(
    conn: &Connection,
    run_id: &str,
    version: i32,
) -> Result<Option<TracePool>, VlvError> {
    match version {
        3 => Ok(None),
        4 => Ok(Some(TracePool(TracePoolContents::Legacy(legacy::load(
            conn, run_id,
        )?)))),
        _ => Ok(Some(TracePool(TracePoolContents::Current(
            load_pool_state(conn, run_id)?,
        )))),
    }
}

struct ModelExclusions<'a> {
    excluded: BTreeSet<&'a str>,
    unmatched: Vec<&'a str>,
}

impl<'a> ModelExclusions<'a> {
    fn resolve(routes: &'a BTreeMap<String, Route>, tokens: &'a [String]) -> Self {
        let mut excluded = BTreeSet::new();
        let mut unmatched = Vec::new();
        let mut seen = HashSet::new();
        for token in tokens.iter().filter(|token| seen.insert(token.as_str())) {
            let mut matched = false;
            for route in routes
                .values()
                .filter(|route| &route.model_id == token || &route.dispatch_model == token)
            {
                matched = true;
                excluded.insert(route.model_id.as_str());
            }
            if !matched {
                unmatched.push(token.as_str());
            }
        }
        Self {
            excluded,
            unmatched,
        }
    }

    fn enrich(&self, mut error: VlvError) -> VlvError {
        if !self.unmatched.is_empty() {
            error.insert_detail("unmatched_exclude_models", json!(self.unmatched));
        }
        error
    }
}

fn candidate_filter_reason(
    policy: &Policy,
    role: &RolePolicyInput,
    name: &str,
    id: &str,
    route: &Route,
    args: &ResourceAcquireArgs,
    exclusions: &ModelExclusions<'_>,
) -> Option<&'static str> {
    if policy.quota_groups[&route.quota_group].disabled {
        return Some("quota_group_disabled");
    }
    let matches_role = || route.role_patterns.iter().any(|p| glob_match(p, name));
    match route.role_filter_mode {
        ResourceFilterMode::Allowlist if !matches_role() => return Some("role_allowlist"),
        ResourceFilterMode::Denylist if matches_role() => return Some("role_denylist"),
        _ => {}
    }
    let rank = |tier: &str| {
        policy
            .tier_order
            .iter()
            .position(|t| t == tier)
            .expect("configured tier")
    };
    if let Some(min) = &role.min_tier {
        if route
            .tier
            .as_deref()
            .is_none_or(|tier| rank(tier) < rank(min))
        {
            return Some("below_min_tier");
        }
    }
    if route.scarce && !role.allow_scarce {
        return Some("scarce_disallowed");
    }
    if args.exclude.iter().any(|excluded| excluded == id) {
        return Some("excluded_route");
    }
    if exclusions.excluded.contains(route.model_id.as_str()) {
        return Some("excluded_model");
    }
    None
}

#[derive(Default)]
struct RouteScan<'a> {
    representatives: Vec<(&'a str, &'a Route, EffectiveResource<'a>)>,
    skipped: Vec<Value>,
    next_expiry: Option<(i64, &'a str)>,
    waitable: bool,
}

impl PoolState {
    fn primary_availability<'a>(
        &'a self,
        id: &str,
        route: &Route,
        now_ms: i64,
        remaining_wait: Option<Duration>,
        scan: &mut RouteScan<'a>,
    ) -> Option<EffectiveResource<'a>> {
        let effect = self.evaluate_route(id, route, now_ms);
        if let Some(until) = effect.cooldown_until {
            let expiry = (now_ms + effect.remaining_ms, until);
            scan.next_expiry = Some(scan.next_expiry.map_or(expiry, |old| old.min(expiry)));
            scan.waitable |= remaining_wait
                .is_some_and(|wait| Duration::from_millis(effect.remaining_ms as u64) <= wait);
            scan.skipped.push(json!({
                "route_id": id, "reason": "cooldown", "cooldown_until": until,
                "remaining_ms": effect.remaining_ms,
            }));
            return None;
        }
        if effect.available_slots == 0 {
            scan.waitable = true;
            let reason = if effect.health == ResourceHealth::Probing {
                "probing_busy"
            } else {
                "capacity_exhausted"
            };
            scan.skipped.push(json!({
                "route_id": id, "reason": reason, "holders": self.blocking_holders(id, &effect),
            }));
            return None;
        }
        Some(effect)
    }

    fn scan_routes<'a>(
        &'a self,
        name: &str,
        role: &'a RolePolicyInput,
        request: &AcquireRequest<'_>,
        exclusions: &ModelExclusions<'_>,
        now_ms: i64,
        remaining_wait: Option<Duration>,
    ) -> RouteScan<'a> {
        let mut scan = RouteScan::default();
        for group in &role.prefer {
            let mut represented = HashSet::new();
            for id in group {
                let route = &self.policy.routes[id];
                if let Some(reason) = candidate_filter_reason(
                    &self.policy,
                    role,
                    name,
                    id,
                    route,
                    request.args,
                    exclusions,
                ) {
                    scan.skipped.push(json!({"route_id": id, "reason": reason}));
                    continue;
                }
                if let Some(effect) =
                    self.primary_availability(id, route, now_ms, remaining_wait, &mut scan)
                {
                    if represented.insert(&route.quota_group) {
                        scan.representatives.push((id, route, effect));
                    }
                }
            }
            if !scan.representatives.is_empty() {
                break;
            }
        }
        scan
    }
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

fn draw_representative(
    pool: &PoolState,
    scan: &RouteScan<'_>,
    conn: &Connection,
) -> Result<usize, VlvError> {
    if scan.representatives.len() == 1 {
        return Ok(0);
    }
    let entries: Vec<_> = scan
        .representatives
        .iter()
        .map(|(_, route, _)| {
            (
                pool.policy.quota_groups[&route.quota_group].weight,
                route.cost_factor,
            )
        })
        .collect();
    let raw: i64 = conn.query_row("SELECT random()", [], |row| row.get(0))?;
    Ok(pick_weighted_interval(
        &normalized_pool_weights(&entries),
        random_unit_interval(raw),
    ))
}

fn options_for(
    group: &QuotaGroupInput,
    role: &RolePolicyInput,
    route_id: &str,
    route: &Route,
) -> (HostOptions, Option<String>) {
    let mut options = HostOptions::new();
    if let (Some(key), Some(effort)) = (&group.effort_key, &role.recommended_effort) {
        options.insert(key.clone(), HostOptionValue::String(effort.clone()));
    }
    options.extend(route.options.clone());
    for token in [&route.model_id, route_id] {
        if let Some(overrides) = role.overrides.get(token) {
            options.extend(overrides.clone());
        }
    }
    let effort = match group.effort_key.as_ref().and_then(|key| options.get(key)) {
        Some(HostOptionValue::String(effort)) => Some(effort.clone()),
        None => role.recommended_effort.clone(),
        _ => unreachable!("policy validates every configured effort option"),
    };
    (options, effort)
}

struct AcquireRequest<'a> {
    state: &'a Path,
    args: &'a ResourceAcquireArgs,
    slots: Vec<&'a str>,
}

enum Acquisition {
    Ready,
    Completed(CommandOutput),
    Blocked {
        error: VlvError,
        next_expiry: Option<i64>,
    },
}

#[derive(Clone, Copy)]
enum AcquirePhase {
    Immediate,
    Preflight(Instant),
    WaitWrite(Instant),
}

struct WriteHolder<'a> {
    holder: &'a NodeRecord,
    actor: &'a NodeRecord,
}

impl AcquireRequest<'_> {
    fn status_hint(&self, run_id: &str) -> String {
        format_command(self.state, &format!("resource status --run {run_id}"))
    }

    fn check_holder_leases(
        &self,
        pool: &PoolState,
        ownership: &WriteHolder<'_>,
    ) -> Result<(), VlvError> {
        let WriteHolder { holder, actor } = ownership;
        let attempt = if actor.parent_id.is_some() {
            format!(" --attempt {}", actor.attempt)
        } else {
            String::new()
        };
        for lease in pool
            .leases
            .iter()
            .filter(|lease| lease.holder_node_id == holder.id)
        {
            let target = &lease.target_id;
            match lease.kind {
                LeaseKind::Route if self.args.role.is_some() => {
                    let release = format_command(
                        self.state,
                        &format!(
                            "resource release --model --for {} --as {}{attempt}",
                            holder.id, actor.id
                        ),
                    );
                    return Err(VlvError::conflict(
                        format!("node {} already holds model route {target:?} (no new leases were acquired); verify lease ownership before running {release}, or use --for <other_child_id>", holder.id),
                        json!({"holder_node_id": holder.id, "existing_route_id": target, "existing_lease_id": lease.lease_id}),
                    ));
                }
                LeaseKind::Slot if self.slots.contains(&target.as_str()) => {
                    let status = self.status_hint(&holder.run_id);
                    return Err(VlvError::conflict(
                        format!("node {} already holds slot {target:?} (no new leases were acquired); inspect {status} and omit the slot or release its existing lease first", holder.id),
                        json!({"holder_node_id": holder.id, "slot_id": target, "existing_lease_id": lease.lease_id}),
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn blocked_slot(
        &self,
        pool: &PoolState,
        run_id: &str,
    ) -> Result<Option<(&str, VlvError)>, VlvError> {
        let mut full = None;
        for &id in &self.slots {
            let capacity = pool
                .policy
                .slots
                .get(id)
                .ok_or_else(|| missing_target(run_id, "slot", id))?;
            let holders: Vec<_> = pool
                .target_leases(LeaseKind::Slot, id)
                .map(|lease| &lease.holder_node_id)
                .collect();
            if full.is_none() && holders.len() >= *capacity as usize {
                let status = self.status_hint(run_id);
                let mut error = VlvError::rule_rejected(
                    RuleCode::CapacityExhausted,
                    format!(
                        "slot {id:?} has no available capacity; inspect active leases via {status}"
                    ),
                    json!({"slot_id": id, "capacity": capacity, "active_leases": holders.len(), "holders": holders}),
                );
                if self.args.role.is_some() {
                    error.insert_detail("blocked_by", json!(id));
                }
                full = Some((id, error));
            }
        }
        Ok(full)
    }

    fn role_exhausted(
        &self,
        name: &str,
        on_exhausted: OnExhausted,
        scan: &RouteScan<'_>,
    ) -> VlvError {
        let holders: BTreeSet<_> = scan
            .skipped
            .iter()
            .filter_map(|item| item["holders"].as_array())
            .flatten()
            .map(|holder| holder.as_str().expect("skipped holder is a node ID"))
            .collect();
        VlvError::rule_rejected(
            RuleCode::ResourceExhausted,
            format!("no eligible available route for role {name:?} (on_exhausted: {}); inspect details.skipped and honor on_exhausted", on_exhausted.as_str()),
            json!({
                "role": name, "on_exhausted": on_exhausted, "skipped": scan.skipped,
                "next_cooldown_expiry": scan.next_expiry.map(|(_, timestamp)| timestamp), "holders": holders,
            }),
        )
    }

    fn evaluate(
        &self,
        tx: &Transaction<'_>,
        run_id: &str,
        ownership: Option<&WriteHolder<'_>>,
        phase: AcquirePhase,
    ) -> Result<Acquisition, VlvError> {
        let pool = load_pool_state(tx, run_id)?;
        let exclusions = ModelExclusions::resolve(&pool.policy.routes, &self.args.exclude_model);
        let result = self.evaluate_pool(tx, run_id, &pool, &exclusions, ownership, phase);
        match result {
            Ok(Acquisition::Blocked { error, next_expiry }) => Ok(Acquisition::Blocked {
                error: exclusions.enrich(error),
                next_expiry,
            }),
            Err(error) => Err(exclusions.enrich(error)),
            Ok(other) => Ok(other),
        }
    }

    fn evaluate_pool(
        &self,
        tx: &Transaction<'_>,
        run_id: &str,
        pool: &PoolState,
        exclusions: &ModelExclusions<'_>,
        ownership: Option<&WriteHolder<'_>>,
        phase: AcquirePhase,
    ) -> Result<Acquisition, VlvError> {
        if let Some(ownership) = ownership {
            self.check_holder_leases(pool, ownership)?;
        }
        let full_slot = self.blocked_slot(pool, run_id)?;
        let role = match &self.args.role {
            Some(name) => {
                let role = pool.policy.roles.get(name).ok_or_else(|| {
                    let status = self.status_hint(run_id);
                    VlvError::not_found(
                        format!("resource role {name:?} is not configured in run {run_id}; run {status} to list configured roles"),
                        json!({"run_id": run_id, "role_name": name}),
                    )
                })?;
                Some((name, role))
            }
            None => None,
        };
        let remaining_wait = match phase {
            AcquirePhase::Immediate => None,
            AcquirePhase::Preflight(deadline) | AcquirePhase::WaitWrite(deadline) => {
                Some(deadline.saturating_duration_since(Instant::now()))
            }
        };
        if remaining_wait.is_none() {
            if let Some((_, error)) = full_slot {
                return Err(error);
            }
        }

        let now_ms = db::now_epoch_ms();
        let mut selection = None;
        if let Some((name, role)) = role {
            let scan = pool.scan_routes(name, role, self, exclusions, now_ms, remaining_wait);
            if scan.representatives.is_empty() {
                let mut error = self.role_exhausted(name, role.on_exhausted, &scan);
                if let Some((id, _)) = &full_slot {
                    error.insert_detail("blocked_by", json!(id));
                }
                return if remaining_wait.is_some() && scan.waitable {
                    Ok(Acquisition::Blocked {
                        error,
                        next_expiry: scan.next_expiry.map(|(ms, _)| ms),
                    })
                } else {
                    Err(error)
                };
            }
            selection = Some((name, role, scan));
        }
        if let Some((_, error)) = full_slot {
            return Ok(Acquisition::Blocked {
                error,
                next_expiry: None,
            });
        }
        if matches!(phase, AcquirePhase::Preflight(_)) {
            return Ok(Acquisition::Ready);
        }

        let mut data = json!({
            "run_id": run_id, "acquired": ownership.is_some(),
            "holder_node_id": ownership.map(|w| &w.holder.id), "route": null,
        });
        let mut targets = Vec::new();
        if let Some((name, role, scan)) = selection {
            let winner = draw_representative(pool, &scan, tx)?;
            let (id, route, effect) = &scan.representatives[winner];
            let (options, effort) = options_for(
                &pool.policy.quota_groups[&route.quota_group],
                role,
                id,
                route,
            );
            let mut selected = pool.route_json(id, route, effect, ownership.is_some());
            selected["options"] = json!(options);
            data["route"] = selected;
            data["role"] = json!(name);
            data["recommended_effort"] = json!(effort);
            data["skipped"] = json!(scan.skipped);
            if ownership.is_some() {
                for cd in &effect.probing_scopes {
                    tx.execute(
                        "UPDATE resource_cooldowns SET health_state = 'probing', updated_at = ?1
                         WHERE run_id = ?2 AND scope_type = ?3 AND scope_id = ?4 AND health_state = 'cooldown'",
                        params![db::format_epoch_ms_rfc3339(now_ms), run_id, cd.scope_type, cd.scope_id],
                    )?;
                }
                targets.push((LeaseKind::Route, *id));
            }
        }
        if let Some(ownership) = ownership {
            targets.extend(self.slots.iter().map(|&id| (LeaseKind::Slot, id)));
            data["leases"] = json!(write_leases(tx, ownership, targets, now_ms)?);
        }
        let mut response = output("resource acquire", data);
        response
            .warnings
            .extend(exclusions.unmatched.iter().map(|token| {
                warning(
                    crate::protocol::WarningCode::UnmatchedExcludeModel,
                    format!(
                    "exclude-model token {token:?} matches no configured logical or dispatch model"
                ),
                )
            }));
        Ok(Acquisition::Completed(response))
    }

    fn evaluate_write(
        &self,
        tx: &Transaction<'_>,
        actor_id: &str,
        holder_id: &str,
        pinned_attempt: &mut Option<u64>,
        phase: AcquirePhase,
    ) -> Result<Acquisition, VlvError> {
        let holder = db::get_node(tx, holder_id)?;
        check_run_scope(Some(&holder), self.args.run.as_deref())?;
        let run = db::get_run(tx, &holder.run_id)?;
        let actor = authorize_write(
            tx,
            self.state,
            Some(actor_id),
            self.args.attempt,
            &run,
            Some(&holder),
            WriteAction::ResourceAcquire {
                model: self.args.role.is_some(),
            },
        )?;
        if !matches!(phase, AcquirePhase::Immediate) {
            let expected = *pinned_attempt.get_or_insert(holder.attempt);
            if holder.attempt != expected {
                return Err(VlvError::conflict(
                    format!("holder {holder_id} changed attempt from {expected} to {}; acquire again for the current dispatch", holder.attempt),
                    json!({"holder_node_id": holder_id, "expected_holder_attempt": expected, "holder_attempt": holder.attempt}),
                ));
            }
        }
        require_status(
            &holder,
            self.state,
            "resource acquire",
            &[NodeStatus::Pending, NodeStatus::Active],
        )?;
        self.evaluate(
            tx,
            &run.id,
            Some(&WriteHolder {
                holder: &holder,
                actor: &actor,
            }),
            phase,
        )
    }
}

fn write_leases(
    tx: &Transaction<'_>,
    ownership: &WriteHolder<'_>,
    targets: Vec<(LeaseKind, &str)>,
    now_ms: i64,
) -> Result<Vec<Value>, VlvError> {
    let WriteHolder { holder, actor } = ownership;
    let now = db::format_epoch_ms_rfc3339(now_ms);
    let mut created = Vec::with_capacity(targets.len());
    for (kind, target_id) in targets {
        let lease_id = db::next_id(tx, "lease")?;
        let table = kind.table();
        let column = kind.target_column();
        tx.execute(&format!(
            "INSERT INTO {table}(lease_id, run_id, {column}, holder_node_id, holder_attempt, acquired_by_node_id, acquired_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![lease_id, holder.run_id, target_id, holder.id, holder.attempt, actor.id, now])?;
        created.push(ResourceLease {
            lease_id,
            kind,
            target_id: target_id.to_owned(),
            holder_node_id: holder.id.clone(),
            holder_attempt: holder.attempt,
            acquired_by_node_id: actor.id.clone(),
            acquired_at: now.clone(),
        });
    }
    let seq = db::append_event(
        tx,
        &holder.run_id,
        Some(&holder.id),
        "resource_acquired",
        Some(&actor.id),
        &json!({"leases": created.iter().map(ResourceLease::event_json).collect::<Vec<_>>()}),
        &now,
    )?;
    Ok(created
        .iter()
        .map(|lease| {
            let mut data = lease.json();
            data["event_seq"] = json!(seq);
            data
        })
        .collect())
}

pub fn cmd_acquire(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceAcquireArgs,
) -> Result<CommandOutput, VlvError> {
    if let Some(role) = &args.role {
        required_text(role, "--role")?;
        if !args.dry_run && args.for_node.is_none() {
            return Err(VlvError::usage(
                "resource acquire --role requires --for <child_id>; use --dry-run to preview",
                json!({"argument": "--for"}),
            ));
        }
    }
    let mut seen = HashSet::new();
    let slots = args
        .slot
        .iter()
        .map(String::as_str)
        .filter(|&id| seen.insert(id))
        .collect();
    let request = AcquireRequest {
        state: state_dir,
        args: &args,
        slots,
    };
    if args.dry_run {
        let mut conn = db::open_db_readonly(state_dir)?;
        require_v5(db::db_schema_version(&conn)?, "resource acquire --dry-run")?;
        let tx = conn.transaction()?;
        let run = resolve_readonly_run_id(&tx, args.run.as_deref(), None)?.ok_or_else(|| {
            VlvError::not_found(
                "no active run found; specify --run <run_id>",
                json!({"argument": "--run"}),
            )
        })?;
        let Acquisition::Completed(response) =
            request.evaluate(&tx, &run, None, AcquirePhase::Immediate)?
        else {
            unreachable!("preview completes immediately or returns an error");
        };
        tx.commit()?;
        return Ok(response);
    }

    let actor = require_actor(actor, "resource acquire")?;
    let holder = args.for_node.as_deref().unwrap_or(actor);
    let mut conn = db::open_db_existing(state_dir)?;
    if !args.wait {
        return db::with_write_tx(&mut conn, |tx| {
            let Acquisition::Completed(response) =
                request.evaluate_write(tx, actor, holder, &mut None, AcquirePhase::Immediate)?
            else {
                unreachable!("immediate acquire completes or returns an error");
            };
            Ok(response)
        });
    }
    acquire_wait(
        &request,
        &mut conn,
        actor,
        holder,
        DEFAULT_WAIT_TIMEOUT,
        WAIT_POLL_INTERVAL,
    )
}

fn acquire_wait(
    request: &AcquireRequest<'_>,
    conn: &mut Connection,
    actor: &str,
    holder: &str,
    timeout: Duration,
    poll: Duration,
) -> Result<CommandOutput, VlvError> {
    let start = Instant::now();
    let deadline = start + timeout;
    let mut expected_attempt = None;
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let outcome = request.evaluate_write(
            &tx,
            actor,
            holder,
            &mut expected_attempt,
            AcquirePhase::Preflight(deadline),
        )?;
        tx.commit()?;

        let outcome = if matches!(outcome, Acquisition::Ready) {
            db::with_write_tx(conn, |tx| {
                request.evaluate_write(
                    tx,
                    actor,
                    holder,
                    &mut expected_attempt,
                    AcquirePhase::WaitWrite(deadline),
                )
            })?
        } else {
            outcome
        };
        match outcome {
            Acquisition::Completed(mut response) => {
                response.data["waited_ms"] = json!(start.elapsed().as_millis());
                return Ok(response);
            }
            Acquisition::Blocked {
                mut error,
                next_expiry,
            } => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let mut delay = poll.min(remaining);
                if let Some(until_ms) = next_expiry {
                    delay = delay.min(Duration::from_millis(
                        (until_ms - db::now_epoch_ms()).max(0) as u64,
                    ));
                }
                std::thread::sleep(delay);
                if Instant::now() >= deadline {
                    error.insert_detail("wait_timed_out", json!(true));
                    error.insert_detail("waited_ms", json!(start.elapsed().as_millis()));
                    return Err(error);
                }
            }
            Acquisition::Ready => unreachable!("a ready preflight is reevaluated for writing"),
        }
    }
}

pub fn cmd_release(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResourceReleaseArgs,
) -> Result<CommandOutput, VlvError> {
    let actor_id = require_actor(actor, "resource release")?;
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let holder = db::get_node(tx, args.for_node.as_deref().unwrap_or(actor_id))?;
        let run = db::get_run(tx, &holder.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            Some(actor_id),
            args.attempt,
            &run,
            Some(&holder),
            WriteAction::ResourceRelease,
        )?;
        let now = db::format_epoch_ms_rfc3339(db::now_epoch_ms());
        let mut leases = db::resource_leases(tx, &run.id, Some(std::slice::from_ref(&holder.id)))?;
        if !args.all {
            leases.retain(|lease| match lease.kind {
                LeaseKind::Route => args.model,
                LeaseKind::Slot => args.slot.contains(&lease.target_id),
            });
        }
        let released = db::release_resource_leases(
            tx,
            &run.id,
            Some(&holder.id),
            &actor.id,
            "explicit_release",
            &now,
            leases,
        )?;
        Ok(output(
            "resource release",
            json!({"run_id": run.id, "holder_node_id": holder.id, "released_leases": released}),
        ))
    })
}

fn resolve_cooldown_scope(
    pool: &PoolState,
    run_id: &str,
    target: &str,
    scope: CooldownScope,
) -> Result<(String, String), VlvError> {
    let policy = &pool.policy;
    if policy.slots.contains_key(target) {
        return Err(VlvError::usage(
            format!("slot {target:?} does not support cooldown or recovery"),
            json!({"run_id": run_id, "target_kind": "slot", "target_id": target}),
        ));
    }
    let kind = match scope {
        CooldownScope::Auto => {
            if let Some(route) = policy.routes.get(target) {
                return Ok(("quota_group".into(), route.quota_group.clone()));
            }
            if policy.has_scope("quota_group", target) {
                "quota_group"
            } else if policy.has_scope("provider", target) {
                "provider"
            } else {
                return Err(VlvError::not_found(
                    format!("target {target:?} does not match any route, quota group, or provider in run {run_id}"),
                    json!({"run_id": run_id, "target": target, "scope": "auto"}),
                ));
            }
        }
        CooldownScope::Route => "route",
        CooldownScope::QuotaGroup => "quota_group",
        CooldownScope::Provider => "provider",
    };
    if !policy.has_scope(kind, target) {
        return Err(missing_target(run_id, kind, target));
    }
    Ok((kind.to_owned(), target.to_owned()))
}

fn resolve_recover_scope(
    pool: &PoolState,
    run_id: &str,
    target: &str,
    scope: CooldownScope,
    now_ms: i64,
) -> Result<(String, String), VlvError> {
    if scope == CooldownScope::Auto {
        if let Some(route) = pool.policy.routes.get(target) {
            let specificity = |kind: &str| match kind {
                "route" => 0,
                "quota_group" => 1,
                "provider" => 2,
                _ => unreachable!("v5 cooldown scope"),
            };
            if let Some(cd) = pool
                .cooldowns
                .iter()
                .filter(|cd| pool.in_scope(target, route, cd))
                .min_by_key(|cd| (now_ms >= cd.cooldown_until_ms, specificity(&cd.scope_type)))
            {
                return Ok((cd.scope_type.clone(), cd.scope_id.clone()));
            }
        }
    }
    resolve_cooldown_scope(pool, run_id, target, scope)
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
        let (scope_type, scope_id) =
            resolve_cooldown_scope(&pool, &run.id, &args.target, args.scope)?;
        let affected = pool.policy.affected_routes(&scope_type, &scope_id);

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
        let (scope_type, scope_id) =
            resolve_recover_scope(&pool, &run.id, &args.target, args.scope, now_ms)?;
        let affected = pool.policy.affected_routes(&scope_type, &scope_id);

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
    use crate::{
        model::{AskArgs, CancelArgs, FailArgs, InitArgs, ResumeArgs, RetryArgs, SpawnArgs},
        ops::{
            collab::cmd_ask,
            execution::{cmd_cancel, cmd_fail, cmd_retry},
            lifecycle::{cmd_init, cmd_resume, cmd_spawn},
        },
    };

    const WAIT_POLICY: &str = r#"{
        "quota_groups": {"g": {}},
        "models": {"m": {"routes": {"g": {"capacity": 1}}}},
        "roles": {"worker": {"prefer": [["m"]]}},
        "slots": {"busy": {"capacity": 1}, "free": {"capacity": 1}}
    }"#;

    struct WaitEnv {
        dir: tempfile::TempDir,
        root: String,
        run: String,
    }

    impl WaitEnv {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let init = cmd_init(
                dir.path(),
                InitArgs {
                    goal: Some("test resource wait".into()),
                    workspace: Some(dir.path().to_path_buf()),
                    budget: Default::default(),
                    notify: None,
                    new_run: false,
                    contract: None,
                },
            )
            .unwrap();
            let env = Self {
                dir,
                root: init.data["node_id"].as_str().unwrap().into(),
                run: init.data["run_id"].as_str().unwrap().into(),
            };
            env.set_policy(WAIT_POLICY);
            env
        }

        fn state(&self) -> &Path {
            self.dir.path()
        }

        fn set_policy(&self, policy: &str) {
            let file = self.state().join("policy.json");
            std::fs::write(&file, policy).unwrap();
            cmd_set(
                self.state(),
                Some(&self.root),
                ResourceSetArgs {
                    file,
                    run: None,
                    reset_health: false,
                    attempt: None,
                },
            )
            .unwrap();
        }

        fn child(&self, goal: &str) -> String {
            cmd_spawn(
                self.state(),
                Some(&self.root),
                SpawnArgs {
                    parent: self.root.clone(),
                    goal: Some(goal.into()),
                    scope: None,
                    acceptance: None,
                    budget: Default::default(),
                    contract: None,
                    after: Vec::new(),
                    key: None,
                    attempt: None,
                },
            )
            .unwrap()
            .data["node_id"]
                .as_str()
                .unwrap()
                .into()
        }

        fn resume(&self, node: &str, attempt: u64) -> u64 {
            cmd_resume(
                self.state(),
                Some(node),
                ResumeArgs {
                    node: node.into(),
                    attempt: Some(attempt),
                    notes_limit: 10,
                },
            )
            .unwrap()
            .data["attempt"]
                .as_u64()
                .unwrap()
        }

        fn conn(&self) -> Connection {
            db::open_db_existing(self.state()).unwrap()
        }

        fn acquire(&self, role: Option<&str>, slots: &[&str], holder: &str) {
            let mut args = acquire_args(role, slots);
            args.for_node = Some(holder.into());
            cmd_acquire(self.state(), Some(&self.root), args).unwrap();
        }

        fn assert_no_leases(&self, conn: &Connection, holder: &str) {
            assert!(db::resource_leases(conn, &self.run, Some(&[holder.into()]))
                .unwrap()
                .is_empty());
        }
    }

    fn acquire_args(role: Option<&str>, slots: &[&str]) -> ResourceAcquireArgs {
        ResourceAcquireArgs {
            role: role.map(str::to_owned),
            exclude: Vec::new(),
            exclude_model: Vec::new(),
            slot: slots.iter().map(|&slot| slot.into()).collect(),
            for_node: None,
            dry_run: false,
            run: None,
            wait: false,
            attempt: None,
        }
    }

    fn preflight(
        request: &AcquireRequest<'_>,
        conn: &mut Connection,
        actor: &str,
        holder: &str,
        pinned: &mut Option<u64>,
        deadline: Instant,
    ) -> Result<Acquisition, VlvError> {
        let tx = conn.transaction()?;
        let outcome = request.evaluate_write(
            &tx,
            actor,
            holder,
            pinned,
            AcquirePhase::Preflight(deadline),
        )?;
        tx.commit()?;
        Ok(outcome)
    }

    #[test]
    fn slot_wait_timeout_keeps_blocker_details_and_writes_no_leases() {
        let env = WaitEnv::new();
        env.acquire(None, &["busy"], &env.root);
        let child = env.child("waiting child");
        let slots = ["free", "busy"];
        let request = AcquireRequest {
            state: env.state(),
            args: &acquire_args(None, &slots),
            slots: slots.to_vec(),
        };
        let mut conn = env.conn();
        let error = acquire_wait(
            &request,
            &mut conn,
            &env.root,
            &child,
            Duration::from_millis(30),
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert_eq!(error.code(), "CAPACITY_EXHAUSTED");
        let details = error.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert!(details["waited_ms"].as_u64().unwrap() >= 30);
        assert_eq!(details["holders"], json!([env.root]));
        env.assert_no_leases(&conn, &child);
    }

    #[test]
    fn mid_wait_invalidation_stops_without_writing_leases() {
        let env = WaitEnv::new();
        env.acquire(None, &["busy"], &env.root);
        let actor = env.child("asking actor");
        let reclaimed = env.child("reclaimed actor");
        let cancelled = env.child("cancelled holder");

        let check = |actor: &str, holder: &str, attempt, expected_code, change: &dyn Fn()| {
            let mut args = acquire_args(None, &["free", "busy"]);
            args.attempt = attempt;
            let request = AcquireRequest {
                state: env.state(),
                args: &args,
                slots: vec!["free", "busy"],
            };
            let mut conn = env.conn();
            let mut pinned = None;
            let deadline = Instant::now() + Duration::from_secs(10);
            assert!(matches!(
                preflight(&request, &mut conn, actor, holder, &mut pinned, deadline).unwrap(),
                Acquisition::Blocked { .. }
            ));
            change();
            let error = preflight(&request, &mut conn, actor, holder, &mut pinned, deadline)
                .err()
                .expect("the next preflight must reject the invalidated request");
            assert_eq!(error.code(), expected_code);
            env.assert_no_leases(&conn, holder);
        };

        let attempt = env.resume(&actor, 0);
        check(&actor, &actor, Some(attempt), "NOT_READY", &|| {
            cmd_ask(
                env.state(),
                Some(&actor),
                AskArgs {
                    node: actor.clone(),
                    question: "Can I continue?".into(),
                    options: Vec::new(),
                    context_refs: Vec::new(),
                    attempt: Some(attempt),
                },
            )
            .unwrap();
        });

        let attempt = env.resume(&reclaimed, 0);
        check(&reclaimed, &reclaimed, Some(attempt), "CONFLICT", &|| {
            assert_ne!(env.resume(&reclaimed, attempt), attempt);
        });

        check(&env.root, &cancelled, None, "INVALID_STATUS", &|| {
            cmd_cancel(
                env.state(),
                Some(&env.root),
                CancelArgs {
                    node: cancelled.clone(),
                    attempt: None,
                    reason: None,
                },
            )
            .unwrap();
        });
    }

    #[test]
    fn wait_write_reloads_policy_after_ready_preflight() {
        let env = WaitEnv::new();
        let child = env.child("waiting child");
        let request = AcquireRequest {
            state: env.state(),
            args: &acquire_args(Some("worker"), &["free"]),
            slots: vec!["free"],
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut conn = env.conn();
        let mut pinned = None;
        assert!(matches!(
            preflight(
                &request,
                &mut conn,
                &env.root,
                &child,
                &mut pinned,
                deadline
            )
            .unwrap(),
            Acquisition::Ready
        ));

        let mut replacement: Value = serde_json::from_str(WAIT_POLICY).unwrap();
        replacement["quota_groups"]["g"]["disabled"] = json!(true);
        env.set_policy(&replacement.to_string());

        let error = db::with_write_tx(&mut conn, |tx| {
            request.evaluate_write(
                tx,
                &env.root,
                &child,
                &mut pinned,
                AcquirePhase::WaitWrite(deadline),
            )
        })
        .err()
        .expect("write transaction must reject the disabled pool");
        assert_eq!(error.code(), "RESOURCE_EXHAUSTED");
        let details = error.details().unwrap();
        assert_eq!(
            details["skipped"],
            json!([{"route_id": "g/m", "reason": "quota_group_disabled"}])
        );
        assert!(details.get("wait_timed_out").is_none());
        env.assert_no_leases(&conn, &child);
    }

    #[test]
    fn wait_pins_the_holder_attempt_across_fail_and_retry() {
        let env = WaitEnv::new();
        env.acquire(None, &["busy"], &env.root);
        let child = env.child("waiting child");
        let request = AcquireRequest {
            state: env.state(),
            args: &acquire_args(Some("worker"), &["busy"]),
            slots: vec!["busy"],
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut conn = env.conn();
        let mut pinned = None;
        assert!(matches!(
            preflight(
                &request,
                &mut conn,
                &env.root,
                &child,
                &mut pinned,
                deadline
            )
            .unwrap(),
            Acquisition::Blocked { .. }
        ));

        cmd_fail(
            env.state(),
            Some(&env.root),
            FailArgs {
                node: child.clone(),
                attempt: None,
                target_attempt: Some(0),
                cascade: false,
                reason: None,
            },
        )
        .unwrap();
        cmd_retry(
            env.state(),
            Some(&env.root),
            RetryArgs {
                node: child.clone(),
                attempt: None,
                reason: None,
            },
        )
        .unwrap();

        for (behavior, phase) in [
            (
                TransactionBehavior::Deferred,
                AcquirePhase::Preflight(deadline),
            ),
            (
                TransactionBehavior::Immediate,
                AcquirePhase::WaitWrite(deadline),
            ),
        ] {
            let tx = conn.transaction_with_behavior(behavior).unwrap();
            let error = request
                .evaluate_write(&tx, &env.root, &child, &mut pinned, phase)
                .err()
                .expect("the original wait must reject the retried holder");
            assert_eq!(error.code(), "CONFLICT");
            let details = error.details().unwrap();
            assert_eq!(details["holder_node_id"], child);
            assert_eq!(details["expected_holder_attempt"], 0);
            assert_eq!(details["holder_attempt"], 1);
        }
        env.assert_no_leases(&conn, &child);
    }

    #[test]
    fn a_release_after_the_wait_deadline_does_not_acquire_a_lease() {
        let env = WaitEnv::new();
        env.acquire(None, &["busy"], &env.root);
        let child = env.child("waiting child");
        let request = AcquireRequest {
            state: env.state(),
            args: &acquire_args(None, &["busy"]),
            slots: vec!["busy"],
        };
        let mut conn = env.conn();
        let timeout = Duration::from_millis(300);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                cmd_release(
                    env.state(),
                    Some(&env.root),
                    ResourceReleaseArgs {
                        all: false,
                        model: false,
                        slot: vec!["busy".into()],
                        for_node: None,
                        attempt: None,
                    },
                )
                .unwrap();
            });
            acquire_wait(
                &request,
                &mut conn,
                &env.root,
                &child,
                timeout,
                Duration::from_secs(1),
            )
        });
        let error = result.unwrap_err();
        assert_eq!(error.code(), "CAPACITY_EXHAUSTED");
        assert_eq!(error.details().unwrap()["wait_timed_out"], true);
        assert!(db::resource_leases(&conn, &env.run, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn wait_wakes_at_short_cooldown_expiry_and_acquires_in_probing() {
        let env = WaitEnv::new();
        let child = env.child("waiting child");
        let request = AcquireRequest {
            state: env.state(),
            args: &acquire_args(Some("worker"), &[]),
            slots: Vec::new(),
        };
        let mut conn = env.conn();
        cmd_cooldown(
            env.state(),
            Some(&env.root),
            ResourceCooldownArgs {
                target: "g/m".into(),
                scope: CooldownScope::Route,
                until: None,
                for_duration: Some("300ms".into()),
                reason: "short cooldown".into(),
                evidence: None,
                attempt: None,
            },
        )
        .unwrap();

        // Polling alone would reach the deadline before the next preflight.
        let result = acquire_wait(
            &request,
            &mut conn,
            &env.root,
            &child,
            Duration::from_secs(4),
            Duration::from_secs(4),
        )
        .unwrap();
        assert_eq!(result.data["route"]["health"], "probing");
        let lease = &result.data["leases"][0];
        assert_eq!(lease["target_id"], "g/m");
        assert_eq!(lease["holder_node_id"], child);
        assert!(result.data["waited_ms"].as_u64().unwrap() >= 150);
    }

    #[test]
    fn role_and_slot_wait_timeout_keeps_slot_and_route_blocker_details() {
        let env = WaitEnv::new();
        let model_holder = env.child("model holder");
        env.acquire(Some("worker"), &[], &model_holder);
        env.acquire(None, &["busy"], &env.root);
        let child = env.child("waiting child");
        let request = AcquireRequest {
            state: env.state(),
            args: &acquire_args(Some("worker"), &["busy"]),
            slots: vec!["busy"],
        };
        let mut conn = env.conn();
        let error = acquire_wait(
            &request,
            &mut conn,
            &env.root,
            &child,
            Duration::from_millis(30),
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert_eq!(error.code(), "RESOURCE_EXHAUSTED");
        let details = error.details().unwrap();
        assert_eq!(details["wait_timed_out"], true);
        assert_eq!(details["blocked_by"], "busy");
        assert_eq!(
            details["skipped"],
            json!([{
                "route_id": "g/m", "reason": "capacity_exhausted", "holders": [model_holder],
            }])
        );
        env.assert_no_leases(&conn, &child);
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
}
