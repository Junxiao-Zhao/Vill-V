use std::path::{Component, Path, PathBuf};

use crate::model::{Contract, NodeRecord};

pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if normalized.file_name().is_some() => {
                normalized.pop();
            }
            Component::ParentDir if normalized.has_root() => {}
            component => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

pub fn resolve_scope_path(raw: &str, workspace: &Path) -> PathBuf {
    normalize_lexical(&workspace.join(raw))
}

pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    let (a, b) = (normalize_lexical(a), normalize_lexical(b));
    a.starts_with(&b) || b.starts_with(&a)
}

pub fn deepest_prefix_len(cwd: &Path, workspace: &Path) -> Option<usize> {
    let (cwd, workspace) = (normalize_lexical(cwd), normalize_lexical(workspace));
    cwd.starts_with(&workspace)
        .then(|| workspace.components().count())
}

pub fn note_matches_scope(
    note_scope: &str,
    node: &NodeRecord,
    contract: &Contract,
    workspace: &Path,
) -> bool {
    let scope = note_scope.trim();
    if matches!(scope, "*" | "global" | "")
        || scope == node.id
        || scope == contract.scope.text().trim()
    {
        return true;
    }
    let path = resolve_scope_path(scope, workspace);
    contract
        .scope
        .paths()
        .iter()
        .any(|raw| paths_overlap(&path, &resolve_scope_path(raw, workspace)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_compare_by_normalized_components() {
        let auth = Path::new("src/auth");
        assert!(!paths_overlap(auth, Path::new("src/auth2")));
        assert!(paths_overlap(auth, Path::new("src/auth/login.rs")));
        assert!(paths_overlap(auth, Path::new(".")));
        let relative = Path::new("../src/./auth/../..");
        assert_eq!(normalize_lexical(relative), Path::new(".."));
        let workspace = Path::new("w/src");
        assert_eq!(
            deepest_prefix_len(Path::new("w/src/auth/.."), workspace),
            Some(2)
        );
        assert_eq!(deepest_prefix_len(Path::new("w/src2"), workspace), None);
    }

    #[test]
    fn notes_match_text_node_or_component_path() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::tests::seed_node(&conn);
        let node = crate::db::get_node(&conn, "n1").unwrap();
        let workspace = Path::new("/work");
        for scope in ["*", "global", "", "n1", " Auth components "] {
            assert!(note_matches_scope(scope, &node, &node.contract, workspace));
        }
        assert!(!note_matches_scope(
            "Auth",
            &node,
            &node.contract,
            workspace
        ));
        let mut contract = node.contract.clone();
        contract.scope = crate::model::ScopeSpec::Structured {
            description: "Auth components".into(),
            paths: vec!["src/auth".into()],
        };
        let matches = |scope| note_matches_scope(scope, &node, &contract, workspace);
        assert!(matches("/work/src/auth/login.rs"));
        assert!(!matches("src/auth2"));
    }
}
