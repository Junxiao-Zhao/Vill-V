use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("failed to read dir {}: {e}", dir.display()))
        .map(|r| r.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files(&path, ext, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

fn slugify_heading(heading: &str) -> String {
    let mut cleaned = String::new();
    for ch in heading.trim().to_lowercase().chars() {
        if matches!(ch, '`' | '*' | '_' | '~') {
            continue;
        }
        if ch.is_alphanumeric() || ch == '-' || ch == ' ' {
            cleaned.push(ch);
        }
    }
    cleaned.replace(' ', "-")
}

fn strip_fenced_code_blocks(text: &str) -> String {
    let mut out = String::new();
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((ch, len)) = fence {
            let t = trimmed.trim_end();
            if t.len() >= len && t.chars().all(|c| c == ch) {
                fence = None;
            }
            continue;
        }
        if let Some(first) = trimmed.chars().next().filter(|&c| c == '`' || c == '~') {
            let count = trimmed.chars().take_while(|&c| c == first).count();
            if count >= 3 {
                fence = Some((first, count));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn extract_headings(text: &str) -> BTreeSet<String> {
    let stripped = strip_fenced_code_blocks(text);
    let mut anchors = BTreeSet::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for line in stripped.lines() {
        let trimmed = line.trim_start();
        let hashes = trimmed.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let slug = slugify_heading(&trimmed[hashes + 1..]);
            let count = counts.entry(slug.clone()).or_insert(0);
            let anchor = if *count == 0 {
                slug
            } else {
                format!("{slug}-{count}")
            };
            *count += 1;
            anchors.insert(anchor);
        }
    }
    anchors
}

fn parse_link_destination(raw: &str) -> Option<String> {
    let s = raw.trim();
    let dest = if let Some(rest) = s.strip_prefix('<') {
        rest.split_once('>')?.0.trim()
    } else {
        s.split_whitespace().next()?
    };
    (!dest.is_empty()).then(|| dest.to_owned())
}

fn extract_markdown_links(text: &str) -> Vec<String> {
    let stripped = strip_fenced_code_blocks(text);
    let mut links = Vec::new();
    for line in stripped.lines() {
        // Reference-style link definition: `[label]: dest "optional title"`
        if let Some(rest) = line.trim_start().strip_prefix('[') {
            if let Some((_, rhs)) = rest.split_once("]:") {
                if let Some(dest) = parse_link_destination(rhs) {
                    links.push(dest);
                }
                continue;
            }
        }
        // Inline links: `[text](dest "optional title")`
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'[' {
                if let Some(close_bracket) = line[i + 1..].find(']') {
                    let after = i + 1 + close_bracket + 1;
                    if bytes.get(after) == Some(&b'(') {
                        if let Some(close_paren) = line[after + 1..].find(')') {
                            if let Some(dest) =
                                parse_link_destination(&line[after + 1..after + 1 + close_paren])
                            {
                                links.push(dest);
                            }
                            i = after + 1 + close_paren + 1;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
    }
    links
}

fn extract_section<'a>(text: &'a str, heading_prefix: &str) -> &'a str {
    let mut start = None;
    let mut end = text.len();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if start.is_none() {
            if line.starts_with(heading_prefix) {
                start = Some(offset);
            }
        } else if line.starts_with("## ") {
            end = offset;
            break;
        }
        offset += line.len();
    }
    let s = start.unwrap_or_else(|| panic!("section {heading_prefix:?} not found"));
    &text[s..end]
}

fn first_backtick_token(cell: &str) -> Option<String> {
    let start = cell.find('`')?;
    let rest = &cell[start + 1..];
    let end = rest.find('`')?;
    Some(rest[..end].to_owned())
}

fn extract_table_first_col_backticks(section: &str) -> BTreeSet<String> {
    let mut items = BTreeSet::new();
    let mut in_table = false;
    for line in section.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            if in_table {
                break;
            }
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').collect();
        if cols.len() < 3 {
            continue;
        }
        let first = cols[1].trim();
        if first.starts_with(":---") || first.starts_with("---") {
            in_table = true;
            continue;
        }
        if in_table {
            if let Some(tok) = first_backtick_token(first) {
                items.insert(tok);
            }
        }
    }
    items
}

fn extract_all_backtick_tokens(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        tokens.push(after[..end].to_owned());
        rest = &after[end + 1..];
    }
    tokens
}

fn run_vlv(state: &Path, args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .arg("--state")
        .arg(state)
        .args(args)
        .output()
        .expect("failed to execute vlv binary");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "vlv {:?} did not emit valid JSON (exit={code}): {e}\nstdout: {stdout}\nstderr: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (code, json)
}

#[test]
fn forward_disclosure_byte_budgets() {
    let root = repo_root();
    let skills_dir = root.join("skills");
    let mut md_files = Vec::new();
    collect_files(&skills_dir, "md", &mut md_files);
    assert!(
        !md_files.is_empty(),
        "expected markdown files under skills/"
    );

    const SINGLE_FILE_CAP: u64 = 21_000;
    let mut total_bytes: u64 = 0;
    for path in &md_files {
        let size = fs::metadata(path).unwrap().len();
        total_bytes += size;
        assert!(
            size <= SINGLE_FILE_CAP,
            "Forward disclosure single-file cap exceeded: {} is {} B (cap {} B); prune redundant prose or move details to CLI --help/errors",
            path.strip_prefix(&root).unwrap().display(),
            size,
            SINGLE_FILE_CAP
        );
    }

    let size_of = |rel: &str| fs::metadata(root.join(rel)).unwrap().len();
    let leaf_bytes =
        size_of("skills/villv/SKILL.md") + size_of("skills/villv/references/execution.md");
    let parent_bytes = leaf_bytes + size_of("skills/villv/adapters.md");
    let review_bytes = parent_bytes + size_of("skills/review-loop/SKILL.md");

    assert!(
        leaf_bytes <= 23_000,
        "routine_leaf hot-start bundle is {leaf_bytes} B (cap 23000 B)"
    );
    assert!(
        parent_bytes <= 43_000,
        "parent_container hot-start bundle is {parent_bytes} B (cap 43000 B)"
    );
    assert!(
        review_bytes <= 63_000,
        "review_loop_driver hot-start bundle is {review_bytes} B (cap 63000 B)"
    );
    assert!(
        total_bytes <= 142_000,
        "full skills/ family is {total_bytes} B (cap 142000 B)"
    );
    let agents = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(
        agents.lines().count() <= 50,
        "AGENTS.md grew to {} lines (cap 50 lines)",
        agents.lines().count()
    );
}

#[test]
fn markdown_local_links_and_anchors_resolve() {
    let root = repo_root();
    let mut docs = vec![root.join("README.md"), root.join("AGENTS.md")];
    collect_files(&root.join("skills"), "md", &mut docs);

    let mut anchors_by_file: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for doc in &docs {
        let content = fs::read_to_string(doc).unwrap();
        anchors_by_file.insert(doc.canonicalize().unwrap(), extract_headings(&content));
    }

    let mut checked = 0usize;
    let mut broken = Vec::new();
    for doc in &docs {
        let content = fs::read_to_string(doc).unwrap();
        let parent = doc.parent().unwrap();
        for target in extract_markdown_links(&content) {
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("mailto:")
            {
                continue;
            }
            checked += 1;
            let (rel, anchor) = match target.split_once('#') {
                Some((r, a)) => (r, Some(a)),
                None => (target.as_str(), None),
            };
            let dest = if rel.is_empty() {
                doc.clone()
            } else {
                parent.join(rel)
            };
            if !dest.exists() {
                broken.push(format!("{}: missing target {target}", doc.display()));
                continue;
            }
            if let Some(anc) = anchor {
                if dest.extension().and_then(|s| s.to_str()) == Some("md") {
                    let canon = dest.canonicalize().unwrap();
                    let anchors = anchors_by_file.entry(canon.clone()).or_insert_with(|| {
                        let txt = fs::read_to_string(&canon).unwrap();
                        extract_headings(&txt)
                    });
                    if !anchors.contains(anc) {
                        broken.push(format!(
                            "{}: missing anchor #{anc} in {}",
                            doc.display(),
                            dest.display()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        checked > 40,
        "expected >40 local links checked, got {checked}"
    );
    assert!(
        broken.is_empty(),
        "Broken local links/anchors:\n{}",
        broken.join("\n")
    );
}

#[test]
fn code_to_doc_structural_parity() {
    let root = repo_root();
    let cli_ref =
        fs::read_to_string(root.join("skills/villv/references/cli-reference.md")).unwrap();
    let readme = fs::read_to_string(root.join("README.md")).unwrap();

    // 1. Exact top-level CLI subcommand set parity: clap == cli-reference.md §2 table
    let clap_cmds: BTreeSet<String> = villv::cli::top_level_subcommands().into_iter().collect();
    let sec2 = extract_section(&cli_ref, "## 2. ");
    let doc_cmds = extract_table_first_col_backticks(sec2);
    assert_eq!(
        clap_cmds, doc_cmds,
        "Mismatch between clap top-level subcommands and cli-reference.md §2 table"
    );

    // 2. Exact VlvError code parity: compiler-enforced RuleCode/VlvError set == cli-reference.md §5 table
    let const_codes: BTreeSet<String> = villv::error::all_error_codes()
        .into_iter()
        .map(str::to_owned)
        .collect();

    let sec5 = extract_section(&cli_ref, "## 5. ");
    let doc_codes = extract_table_first_col_backticks(sec5);
    assert_eq!(
        const_codes, doc_codes,
        "Mismatch between villv::error::all_error_codes() and cli-reference.md §5 error table"
    );

    // 3. Version & schema parity: Cargo.toml & CURRENT_SCHEMA_VERSION == latest row of Version Matrix & README
    let pkg_ver = env!("CARGO_PKG_VERSION");
    let schema_ver = villv::db::CURRENT_SCHEMA_VERSION.to_string();
    let sec1 = extract_section(&cli_ref, "## 1. ");
    let matrix_rows: Vec<&str> = sec1
        .lines()
        .filter(|l| l.trim().starts_with("| `0."))
        .collect();
    let last_row = matrix_rows
        .last()
        .expect("expected version matrix rows in cli-reference.md §1");
    let cols: Vec<&str> = last_row.split('|').collect();
    assert_eq!(
        first_backtick_token(cols[1].trim()).as_deref(),
        Some(pkg_ver),
        "Latest cli-reference.md version matrix row must match CARGO_PKG_VERSION ({pkg_ver})"
    );
    assert_eq!(
        first_backtick_token(cols[2].trim()).as_deref(),
        Some(schema_ver.as_str()),
        "Latest cli-reference.md version matrix row must match CURRENT_SCHEMA_VERSION ({schema_ver})"
    );
    assert!(
        readme.contains(pkg_ver),
        "README.md must mention current CARGO_PKG_VERSION ({pkg_ver})"
    );

    // 4. Cross-platform launcher version & regex parity (POSIX sh + Windows pwsh)
    let has_trimmed_line = |text: &str, expected: &str| text.lines().any(|l| l.trim() == expected);
    let escaped_ver = pkg_ver.replace('.', r"\.");
    let posix_launcher = fs::read_to_string(root.join("skills/villv/bin/vlv")).unwrap();
    assert!(
        has_trimmed_line(&posix_launcher, &format!("required_version='{pkg_ver}'")),
        "skills/villv/bin/vlv required_version must match CARGO_PKG_VERSION ({pkg_ver})"
    );
    assert!(
        has_trimmed_line(
            &posix_launcher,
            &format!("valid = ($0 ~ /^{escaped_ver}(\\+[0-9A-Za-z-]+(\\.[0-9A-Za-z-]+)*)?$/)")
        ),
        "skills/villv/bin/vlv version matcher must match CARGO_PKG_VERSION ({pkg_ver})"
    );
    let ps1_launcher = fs::read_to_string(root.join("skills/villv/bin/vlv.ps1")).unwrap();
    assert!(
        has_trimmed_line(&ps1_launcher, &format!("$requiredVersion = '{pkg_ver}'")),
        "skills/villv/bin/vlv.ps1 $requiredVersion must match CARGO_PKG_VERSION ({pkg_ver})"
    );
    assert!(
        has_trimmed_line(&ps1_launcher, "$identifier = '[0-9A-Za-z-]+'"),
        "skills/villv/bin/vlv.ps1 must define the SemVer build-metadata $identifier class"
    );
    assert!(
        has_trimmed_line(
            &ps1_launcher,
            &format!(
                r#"if ($version -cmatch "\A[^\S\r\n]*(?:(?:vlv|villv)[^\S\r\n]+)?{escaped_ver}(?:\+$identifier(?:\.$identifier)*)?[^\S\r\n]*(?:\r?\n)?\z") {{"#
            )
        ),
        "skills/villv/bin/vlv.ps1 version matcher must match CARGO_PKG_VERSION ({pkg_ver})"
    );

    // 5. Nested subcommand parity for `note` and `resource` against cli-reference.md §2 rows
    let note_row = sec2
        .lines()
        .find(|l| l.trim_start().starts_with("| `note` |"))
        .expect("expected `note` row in cli-reference.md §2");
    let doc_note_subs: BTreeSet<String> = extract_all_backtick_tokens(note_row)
        .into_iter()
        .filter_map(|tok| tok.strip_prefix("note ").map(str::to_owned))
        .collect();
    let clap_note_subs: BTreeSet<String> =
        villv::cli::nested_subcommands("note").into_iter().collect();
    assert_eq!(
        clap_note_subs, doc_note_subs,
        "Mismatch between clap `note` subcommands and cli-reference.md §2 `note` row"
    );

    let resource_row = sec2
        .lines()
        .find(|l| l.trim_start().starts_with("| `resource` |"))
        .expect("expected `resource` row in cli-reference.md §2");
    let resource_parens = resource_row
        .split_once('(')
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(inner, _)| inner)
        .expect("expected parenthesized subcommand list in cli-reference.md §2 `resource` row");
    let doc_resource_subs: BTreeSet<String> = extract_all_backtick_tokens(resource_parens)
        .into_iter()
        .collect();
    let clap_resource_subs: BTreeSet<String> = villv::cli::nested_subcommands("resource")
        .into_iter()
        .collect();
    assert_eq!(
        clap_resource_subs, doc_resource_subs,
        "Mismatch between clap `resource` subcommands and cli-reference.md §2 `resource` row"
    );

    // 6. Exact WarningCode parity: compiler-enforced WarningCode set == cli-reference.md §5 Warnings line
    let warnings_line = sec5
        .lines()
        .find(|l| l.trim_start().starts_with("- **Warnings**:"))
        .expect("expected Warnings bullet in cli-reference.md §5");
    let doc_warnings: BTreeSet<String> = extract_all_backtick_tokens(warnings_line)
        .into_iter()
        .collect();
    let const_warnings: BTreeSet<String> = villv::protocol::all_warning_codes()
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        const_warnings, doc_warnings,
        "Mismatch between villv::protocol::all_warning_codes() and cli-reference.md §5 Warnings line"
    );
}

#[test]
fn no_hardcoded_vendor_model_names_in_public_docs() {
    let root = repo_root();
    let mut docs = vec![root.join("README.md"), root.join("AGENTS.md")];
    collect_files(&root.join("skills"), "md", &mut docs);

    // Finite vendor/model-family deny-list to keep public Vill-V docs model/vendor-agnostic.
    let forbidden = [
        "gpt-4",
        "gpt-5",
        "gpt-6",
        "o1-",
        "o3-",
        "o4-",
        "gemini-1",
        "gemini-2",
        "gemini-3",
        "gemini-4",
        "claude-3",
        "claude-4",
        "claude-5",
        "claude-sonnet",
        "claude-opus",
        "claude-haiku",
        "deepseek-v",
        "deepseek-r",
        "kimi-k",
        "glm-4",
        "glm-5",
        "doubao-",
        "antigravity_ultra",
        "codex_cli",
        "codex-ark",
        "claude-ark",
    ];
    let mut hits = Vec::new();
    for doc in &docs {
        let lower = fs::read_to_string(doc).unwrap().to_lowercase();
        for pat in &forbidden {
            if lower.contains(pat) {
                hits.push(format!(
                    "{}: contains forbidden token {pat:?}",
                    doc.display()
                ));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "Public Vill-V docs must stay model/vendor-agnostic:\n{}",
        hits.join("\n")
    );
}

#[test]
fn reverse_disclosure_cli_errors_and_brief_self_explain() {
    // 1. format_brief stays compact and carries all mandatory directives (use fixed path for OS-independent budget)
    let dir = tempfile::tempdir().unwrap();
    let brief = villv::protocol::format_brief("n2", "run1", Path::new("/state"), 0);
    assert!(
        brief.len() <= 750,
        "format_brief grew to {} B (cap 750 B)",
        brief.len()
    );
    for needle in [
        "Load skill villv.",
        "resume n2 --attempt 0",
        "report n2 --status done",
        "report n2 --status failed",
        "show n2 --state",
    ] {
        assert!(brief.contains(needle), "format_brief missing {needle:?}");
    }

    // 2. Real CLI error paths carry actionable next-step guidance
    let state = dir.path().join("state");
    let (code, init_json) = run_vlv(&state, &["init", "--goal", "audit reverse disclosure"]);
    assert_eq!(code, 0);
    let root_id = init_json["data"]["node_id"].as_str().unwrap().to_owned();
    let run_id = init_json["data"]["run_id"].as_str().unwrap().to_owned();

    // Missing --node with --scope subtree
    let (code, err) = run_vlv(&state, &["note", "list", "--scope", "subtree"]);
    assert_eq!(code, 2);
    assert_eq!(err["error"]["code"], "USAGE_ERROR");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("--node") && msg.contains("omit --scope") && msg.contains("--run"),
        "expected actionable hint in note list error, got: {msg}"
    );

    // Missing required flags on resource acquire/release suggest all alternative flags
    let (code, err) = run_vlv(&state, &["resource", "acquire", "--as", &root_id]);
    assert_eq!(code, 2);
    assert_eq!(err["error"]["code"], "USAGE_ERROR");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("--role <ROLE> (or --slot <SLOT_ID>)"),
        "expected slot alternative hint in resource acquire error, got: {msg}"
    );

    let (code, err) = run_vlv(
        &state,
        &["resource", "acquire", "--exclude", "g/m1", "--as", &root_id],
    );
    assert_eq!(code, 2);
    assert_eq!(err["error"]["code"], "USAGE_ERROR");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("--role <ROLE>") && !msg.contains("(or --slot <SLOT_ID>)"),
        "expected --role without --slot alternative when --exclude is passed, got: {msg}"
    );

    let (code, err) = run_vlv(&state, &["resource", "release", "--as", &root_id]);
    assert_eq!(code, 2);
    assert_eq!(err["error"]["code"], "USAGE_ERROR");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("--model (or --slot <SLOT_ID> or --all)"),
        "expected slot/all alternative hint in resource release error, got: {msg}"
    );

    // resource set --help summarizes top-level v5 JSON policy fields
    let set_help = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .args(["resource", "set", "--help"])
        .output()
        .expect("failed to execute vlv resource set --help");
    assert!(set_help.status.success());
    let help_text = String::from_utf8_lossy(&set_help.stdout);
    for field in ["tier_order", "quota_groups", "models", "roles", "slots"] {
        assert!(
            help_text.contains(field),
            "resource set --help missing top-level field {field:?}:\n{help_text}"
        );
    }

    // Invalid HostOptionValue types explain allowed primitives without leaking internal enum names
    for bad_val in ["null", "[]", "{}"] {
        let bad_policy = dir.path().join("bad_opt.json");
        fs::write(
            &bad_policy,
            format!(
                r#"{{"quota_groups":{{"g":{{}}}},"models":{{"m":{{"routes":{{"g":{{"capacity":1,"options":{{"k":{bad_val}}}}}}}}}}}}}"#
            ),
        )
        .unwrap();
        let (code, err) = run_vlv(
            &state,
            &[
                "resource",
                "set",
                "--file",
                bad_policy.to_str().unwrap(),
                "--as",
                &root_id,
            ],
        );
        assert_eq!(code, 2);
        assert_eq!(err["error"]["code"], "USAGE_ERROR");
        let msg = err["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("a string, boolean, or finite number") && !msg.contains("untagged enum"),
            "expected clear primitive hint for invalid HostOptionValue ({bad_val}), got: {msg}"
        );
    }

    let (_, err) = run_vlv(&state, &["resource", "acquire", "--role", "missing_role"]);
    assert_eq!(err["error"]["code"], "USAGE_ERROR");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains("--for <child_id>") && msg.contains("--dry-run"));

    let (code, err) = run_vlv(
        &state,
        &["resource", "acquire", "--role", "missing_role", "--dry-run"],
    );
    assert_eq!(code, 4);
    assert_eq!(err["error"]["code"], "NOT_FOUND");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains(&format!("resource status --run {run_id} --state")));

    let policy_path = dir.path().join("policy.json");
    fs::write(
        &policy_path,
        r#"{
            "quota_groups": {"g": {"provider": "p1"}},
            "models": {
                "m1": {"tier": "strong", "routes": {"g": {"capacity": 2}}},
                "m2": {"tier": "strong", "routes": {"g": {"capacity": 2}}}
            },
            "roles": {
                "coder": {"prefer": [["m1"]], "min_tier": "strong"},
                "other": {"prefer": [["m2"]]}
            },
            "slots": {"build": {"capacity": 1}}
        }"#,
    )
    .unwrap();
    let (code, _) = run_vlv(
        &state,
        &[
            "resource",
            "set",
            "--file",
            policy_path.to_str().unwrap(),
            "--as",
            &root_id,
        ],
    );
    assert_eq!(code, 0);

    let spawn = |goal| {
        let (code, env) = run_vlv(
            &state,
            &["spawn", &root_id, "--goal", goal, "--as", &root_id],
        );
        assert_eq!(code, 0);
        env["data"]["node_id"].as_str().unwrap().to_owned()
    };
    let child = spawn("child");
    let other = spawn("other");
    let (code, _) = run_vlv(
        &state,
        &[
            "resource", "cooldown", "g", "--for", "1ms", "--reason", "probe", "--as", &root_id,
        ],
    );
    assert_eq!(code, 0);
    std::thread::sleep(std::time::Duration::from_millis(10));
    let (code, acquired) = run_vlv(
        &state,
        &[
            "resource", "acquire", "--role", "coder", "--slot", "build", "--for", &child, "--as",
            &root_id,
        ],
    );
    assert_eq!(code, 0, "{acquired}");

    let (code, err) = run_vlv(
        &state,
        &[
            "resource", "acquire", "--role", "other", "--for", &child, "--as", &root_id,
        ],
    );
    assert_eq!(code, 5);
    assert_eq!(err["error"]["details"]["existing_route_id"], "g/m1");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains(&format!(
        "resource release --model --for {child} --as {root_id} --state"
    )));
    assert!(msg.contains("verify lease ownership"));

    let (code, err) = run_vlv(
        &state,
        &[
            "resource", "acquire", "--slot", "build", "--for", &other, "--as", &root_id,
        ],
    );
    assert_eq!(code, 3);
    assert_eq!(err["error"]["code"], "CAPACITY_EXHAUSTED");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains(&format!("resource status --run {run_id} --state")));

    let (code, err) = run_vlv(
        &state,
        &[
            "resource", "acquire", "--role", "other", "--for", &other, "--as", &root_id,
        ],
    );
    assert_eq!(code, 3);
    assert_eq!(err["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(
        err["error"]["details"]["skipped"][0]["reason"],
        "probing_busy"
    );
    assert_eq!(err["error"]["details"]["skipped"][0]["holders"][0], child);
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains("details.skipped") && msg.contains("on_exhausted"));

    // Invalid --until timestamp -> USAGE_ERROR with RFC3339/--for 30m hint (no past sample)
    let (code, err) = run_vlv(
        &state,
        &[
            "resource",
            "cooldown",
            "g/m1",
            "--until",
            "not-a-timestamp",
            "--reason",
            "test",
            "--as",
            &root_id,
        ],
    );
    assert_eq!(code, 2);
    assert_eq!(err["error"]["code"], "USAGE_ERROR");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("RFC3339") && msg.contains("--for 30m"),
        "expected RFC3339/--for 30m hint on invalid --until, got: {msg}"
    );
}
