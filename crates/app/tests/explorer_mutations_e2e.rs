#![cfg(all(feature = "desktop", target_os = "windows"))]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use nexo_app::desktop::DesktopWorkspace;
use nexo_contracts::WorkspaceId;
use nexo_contracts::explorer::ExplorerMutation;
use nexo_contracts::explorer::{ExplorerChange, ExplorerMutationError};
use nexo_ui::editor::EditorModel;
use nexo_ui::explorer::{ExplorerState, WorkspaceBackend, collect_workspace_file_paths};
use nexo_ui::explorer_mutations_ui::{
    ActiveExplorerMutation, ExplorerDialogKind, check_ambiguous_explorer_paths,
    check_ambiguous_explorer_rename, describe_explorer_mutation_error,
    execute_explorer_mutation_sync, locks_path_or_case_ambiguous,
    take_explorer_mutation_on_completion, validate_explorer_input,
};
use nexo_ui::tabs::TabManager;

fn enable_windows_case_sensitivity(dir: &Path) {
    let status = std::process::Command::new("fsutil.exe")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(dir)
        .arg("enable")
        .status()
        .expect("run fsutil setCaseSensitiveInfo");
    assert!(
        status.success(),
        "fsutil setCaseSensitiveInfo failed for {}",
        dir.display()
    );
}

#[test]
fn prepared_create_rejects_a_replaced_parent_for_files_and_nested_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir_all(root.join("src/existing")).unwrap();
    fs::create_dir_all(root.join("replacement/existing")).unwrap();
    fs::write(root.join("src/original.txt"), "original").unwrap();
    fs::write(root.join("replacement/replacement.txt"), "replacement").unwrap();
    let ws = DesktopWorkspace::open(&root, temp.path().join("state.json")).unwrap();
    let id = ws.workspace_id();
    let mutations = ws.explorer_mutations().unwrap();
    let file = ExplorerDialogKind::prepare_create(mutations, id, "src".into(), false).unwrap();
    let nested = ExplorerDialogKind::prepare_create(mutations, id, "src".into(), true).unwrap();

    fs::rename(root.join("src"), root.join("original")).unwrap();
    fs::rename(root.join("replacement"), root.join("src")).unwrap();
    assert_eq!(
        execute_explorer_mutation_sync(mutations, id, file, vec!["new.txt".into()]),
        Err(ExplorerMutationError::Conflict)
    );
    let names = vec!["existing".into(), "new".into(), "leaf".into()];
    assert_eq!(
        execute_explorer_mutation_sync(mutations, id, nested, names.clone()),
        Err(ExplorerMutationError::Conflict)
    );
    assert!(!root.join("src/new.txt").exists());
    assert!(!root.join("src/existing/new").exists());
    assert!(!root.join("original/existing/new").exists());
    assert_eq!(
        fs::read(root.join("original/original.txt")).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(root.join("src/replacement.txt")).unwrap(),
        b"replacement"
    );

    let fresh = ExplorerDialogKind::prepare_create(mutations, id, "src".into(), true).unwrap();
    execute_explorer_mutation_sync(mutations, id, fresh, names).unwrap();
    assert!(root.join("src/existing/new/leaf").is_dir());
}

#[test]
fn desktop_bridge_rejects_replaced_parent_with_same_source_stamp() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(root.join("replacement")).unwrap();
    fs::write(root.join("src/nota.txt"), "original").unwrap();
    fs::hard_link(root.join("src/nota.txt"), root.join("replacement/nota.txt")).unwrap();

    let ws = DesktopWorkspace::open(&root, temp.path().join("state.json")).unwrap();
    let id = ws.workspace_id();
    let mutations = ws.explorer_mutations().unwrap();
    let path = Path::new("src/nota.txt");
    let target = mutations.inspect_explorer_target(id, path).unwrap();

    fs::rename(root.join("src"), root.join("original")).unwrap();
    fs::rename(root.join("replacement"), root.join("src")).unwrap();
    let live = mutations.inspect_explorer_target(id, path).unwrap();
    assert_eq!(live.stamp, target.stamp);
    assert_ne!(live.parent_identity, target.parent_identity);

    for request in [
        ExplorerMutation::Rename {
            target: target.clone(),
            name: "moved.txt".into(),
        },
        ExplorerMutation::Remove { target },
    ] {
        assert_eq!(
            mutations.mutate_explorer(id, request),
            Err(ExplorerMutationError::Conflict)
        );
    }
    for parent in ["src", "original"] {
        assert_eq!(fs::read_dir(root.join(parent)).unwrap().count(), 1);
        assert_eq!(
            fs::read(root.join(parent).join("nota.txt")).unwrap(),
            b"original"
        );
    }
}

#[test]
fn acceptance_creates_project_tree_writes_renames_recovers_and_verifies_disk() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project_root = tmp.path().join("mi-proyecto");
    fs::create_dir_all(&project_root).unwrap();
    let state_path = tmp.path().join("state.json");

    let ws = DesktopWorkspace::open(&project_root, state_path).expect("open empty project");
    let ws_id = ws.workspace_id();
    let muts = ws
        .explorer_mutations()
        .expect("DesktopWorkspace exposes ExplorerMutations");

    let mut explorer = ExplorerState::new(ws.workspace_name());
    let mut tabs = TabManager::new();

    // 1. Create index.html
    let res_html = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), false).unwrap(),
        validate_explorer_input(
            &ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), false).unwrap(),
            "index.html",
        )
        .unwrap(),
    )
    .expect("create index.html");
    assert!(matches!(res_html.change, ExplorerChange::Created { .. }));

    // 2. Create nested folders: css, js, assets/images
    for folder in ["css", "js", "assets/images"] {
        let kind = ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), true).unwrap();
        let segs = validate_explorer_input(&kind, folder).unwrap();
        execute_explorer_mutation_sync(muts, ws_id, kind, segs).expect(folder);
    }

    // 3. Create css/style.css and js/main.js
    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::from("css"), false).unwrap(),
        vec!["style.css".into()],
    )
    .expect("create css/style.css");

    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::from("js"), false).unwrap(),
        vec!["main.js".into()],
    )
    .expect("create js/main.js");

    // 4. Write & save real content through WorkspaceBackend::save
    ws.save(
        Path::new("index.html"),
        "",
        "<!doctype html><h1>Nexo IDE</h1>\n".into(),
    )
    .expect("save index.html");
    ws.save(
        Path::new("css/style.css"),
        "",
        "body { margin: 0; background: #101318; }\n".into(),
    )
    .expect("save css/style.css");
    ws.save(
        Path::new("js/main.js"),
        "",
        "console.log('Nexo ready');\n".into(),
    )
    .expect("save js/main.js");

    // Verify all files and nested folders exist on disk
    assert!(project_root.join("index.html").is_file());
    assert!(project_root.join("css/style.css").is_file());
    assert!(project_root.join("js/main.js").is_file());
    assert!(project_root.join("assets/images").is_dir());

    // 5. Reject overwrite and outside-workspace traversal
    let dup = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), false).unwrap(),
        vec!["index.html".into()],
    );
    assert_eq!(dup, Err(ExplorerMutationError::AlreadyExists));
    assert!(!describe_explorer_mutation_error(&dup.unwrap_err()).is_empty());

    assert!(
        validate_explorer_input(
            &ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), true).unwrap(),
            "../escape"
        )
        .is_err()
    );

    // 6. Open css/style.css in TabManager, then rename folder css -> styles
    let opened_css = ws.read(Path::new("css/style.css")).unwrap();
    let (tab_id, _) = tabs.open_tab(
        "style.css",
        Some(opened_css.relative_path.clone()),
        Some(opened_css.text),
        false,
    );
    let css_target = muts
        .inspect_explorer_target(ws_id, Path::new("css"))
        .unwrap();
    let renamed = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::Rename { target: css_target },
        vec!["styles".into()],
    )
    .expect("rename css -> styles");
    if let ExplorerChange::Renamed { from, to, .. } = renamed.change {
        tabs.apply_explorer_rename(&from, &to);
        explorer.apply_rename(&from, &to);
    } else {
        panic!("expected Renamed");
    }
    assert_eq!(
        tabs.tab(tab_id).unwrap().relative_path.as_deref(),
        Some(Path::new("styles/style.css"))
    );
    assert!(project_root.join("styles/style.css").is_file());
    assert!(!project_root.join("css").exists());

    // 7. Recoverable remove of js/main.js (never permanent delete)
    let js_target = muts
        .inspect_explorer_target(ws_id, Path::new("js/main.js"))
        .unwrap();
    let removed = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::ConfirmRemove {
            target: js_target,
            affected_tabs: 0,
        },
        vec![],
    )
    .expect("remove js/main.js");
    let recovery_rel = match removed.change {
        ExplorerChange::Removed { recovery, .. } => recovery,
        other => panic!("expected Removed, got {other:?}"),
    };
    assert!(!project_root.join("js/main.js").exists());
    let recovery_abs = project_root.join(&recovery_rel);
    assert!(
        recovery_abs.is_file(),
        "local recovery file must exist on disk"
    );
    assert_eq!(
        fs::read_to_string(&recovery_abs).unwrap(),
        "console.log('Nexo ready');\n"
    );

    // 8. Quick Open index reflects live tree and excludes recovery files
    let quick_open = collect_workspace_file_paths(&ws, 1024);
    assert!(quick_open.contains(&PathBuf::from("index.html")));
    assert!(quick_open.contains(&PathBuf::from("styles/style.css")));
    assert!(!quick_open.contains(&PathBuf::from("js/main.js")));
    assert!(
        !quick_open
            .iter()
            .any(|p| p.to_string_lossy().contains(".nexo-save-removed-"))
    );
}

#[test]
fn acceptance_case_sensitive_hardlinks_never_reassociate_or_close_sibling_tabs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project_root = tmp.path().join("cs-hardlink");
    fs::create_dir_all(&project_root).unwrap();
    enable_windows_case_sensitivity(&project_root);

    let lower_disk = project_root.join("nota.txt");
    let upper_disk = project_root.join("NOTA.txt");
    fs::write(&lower_disk, "contenido compartido").unwrap();
    fs::hard_link(&lower_disk, &upper_disk).unwrap();

    let ws = DesktopWorkspace::open(&project_root, tmp.path().join("state.json")).unwrap();
    let ws_id = ws.workspace_id();
    let muts = ws.explorer_mutations().unwrap();

    // Both hardlinks share the exact same NTFS (volume, file_id), yet are distinct entries.
    let target_lower = muts
        .inspect_explorer_target(ws_id, Path::new("nota.txt"))
        .unwrap();
    let target_upper = muts
        .inspect_explorer_target(ws_id, Path::new("NOTA.txt"))
        .unwrap();
    assert_eq!(target_lower.stamp.volume, target_upper.stamp.volume);
    assert_eq!(target_lower.stamp.file_id, target_upper.stamp.file_id);

    // UI ambiguity policy rejects mutating NOTA.txt when nota.txt is open.
    let mut tabs = TabManager::new();
    let (lower_tab, _) = tabs.open_tab(
        "nota.txt",
        Some(PathBuf::from("nota.txt")),
        Some("contenido compartido".into()),
        false,
    );
    assert!(check_ambiguous_explorer_paths(&tabs, Path::new("NOTA.txt")).is_some());

    // Even if backend renames NOTA.txt -> movida.txt, nota.txt remains on disk and its tab stays put.
    let renamed = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::Rename {
            target: target_upper,
        },
        vec!["movida.txt".into()],
    )
    .expect("rename NOTA.txt -> movida.txt");
    if let ExplorerChange::Renamed { from, to, .. } = renamed.change {
        let updated = tabs.apply_explorer_rename(&from, &to);
        assert!(updated.is_empty());
    } else {
        panic!("expected Renamed");
    }
    assert!(lower_disk.is_file());
    assert!(project_root.join("movida.txt").is_file());
    assert_eq!(
        tabs.tab(lower_tab).unwrap().relative_path.as_deref(),
        Some(Path::new("nota.txt"))
    );

    // Recoverable removal of movida.txt leaves nota.txt intact on disk and in TabManager.
    let movida_target = muts
        .inspect_explorer_target(ws_id, Path::new("movida.txt"))
        .unwrap();
    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::ConfirmRemove {
            target: movida_target,
            affected_tabs: 0,
        },
        vec![],
    )
    .expect("remove movida.txt");
    assert!(lower_disk.is_file());
    assert!(tabs.tab(lower_tab).is_some());
}

#[test]
fn acceptance_case_sensitive_distinct_files_and_wrong_case_rejection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cs_root = tmp.path().join("cs-distinct");
    fs::create_dir_all(&cs_root).unwrap();
    enable_windows_case_sensitivity(&cs_root);

    fs::write(cs_root.join("nota.txt"), "minuscula").unwrap();
    fs::write(cs_root.join("NOTA.txt"), "mayuscula").unwrap();
    let sub_upper = cs_root.join("Árbol");
    let sub_lower = cs_root.join("árbol");
    fs::create_dir_all(&sub_upper).unwrap();
    fs::create_dir_all(&sub_lower).unwrap();
    fs::write(sub_upper.join("Ítem.txt"), "U").unwrap();
    fs::write(sub_lower.join("ítem.txt"), "l").unwrap();

    let ws = DesktopWorkspace::open(&cs_root, tmp.path().join("cs_state.json")).unwrap();
    let ws_id = ws.workspace_id();
    let muts = ws.explorer_mutations().unwrap();

    let t_lower = muts
        .inspect_explorer_target(ws_id, Path::new("nota.txt"))
        .unwrap();
    let t_upper = muts
        .inspect_explorer_target(ws_id, Path::new("NOTA.txt"))
        .unwrap();
    assert_ne!(t_lower.stamp.file_id, t_upper.stamp.file_id);

    let mut tabs = TabManager::new();
    let mut explorer = ExplorerState::new("cs-distinct");
    let (id_lower, _) = tabs.open_tab(
        "nota.txt",
        Some(PathBuf::from("nota.txt")),
        Some("minuscula".into()),
        false,
    );
    let (id_upper, _) = tabs.open_tab(
        "NOTA.txt",
        Some(PathBuf::from("NOTA.txt")),
        Some("mayuscula".into()),
        false,
    );
    explorer.apply_directory_listing(
        Path::new(""),
        ws.entries(Path::new("")).unwrap(),
        Vec::new(),
    );

    // Mutating NOTA.txt updates only NOTA.txt across TabManager and ExplorerState.
    let renamed = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::Rename { target: t_upper },
        vec!["renombrada.txt".into()],
    )
    .unwrap();
    if let ExplorerChange::Renamed { from, to, .. } = renamed.change {
        assert_eq!(tabs.apply_explorer_rename(&from, &to), vec![id_upper]);
        explorer.apply_rename(&from, &to);
    } else {
        panic!("expected Renamed");
    }
    assert_eq!(
        tabs.tab(id_lower).unwrap().relative_path.as_deref(),
        Some(Path::new("nota.txt"))
    );
    assert_eq!(
        tabs.tab(id_upper).unwrap().relative_path.as_deref(),
        Some(Path::new("renombrada.txt"))
    );
    assert!(explorer.visible_rows.iter().any(|r| r.name == "nota.txt"));
    assert!(
        explorer
            .visible_rows
            .iter()
            .any(|r| r.name == "renombrada.txt")
    );

    // Normal case-insensitive directory must reject wrong-case effective spelling.
    let ci_root = tmp.path().join("ci-normal");
    fs::create_dir_all(&ci_root).unwrap();
    fs::write(ci_root.join("nota.txt"), "real").unwrap();
    let ci_ws = DesktopWorkspace::open(&ci_root, tmp.path().join("ci_state.json")).unwrap();
    let ci_id = ci_ws.workspace_id();
    let ci_muts = ci_ws.explorer_mutations().unwrap();
    assert_eq!(
        ci_muts.inspect_explorer_target(ci_id, Path::new("NOTA.txt")),
        Err(ExplorerMutationError::Conflict)
    );
    assert!(ci_ws.read(Path::new("NOTA.txt")).is_err());
    assert!(
        ci_ws
            .save(Path::new("NOTA.txt"), "real", "x".into())
            .is_err()
    );
}

#[test]
fn acceptance_concurrent_source_replacement_and_case_rename_rejected_without_touching_disk() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project_root = tmp.path().join("concurrent-replace");
    fs::create_dir_all(&project_root).unwrap();
    let file_path = project_root.join("nota.txt");
    fs::write(&file_path, "v1").unwrap();

    let ws = DesktopWorkspace::open(&project_root, tmp.path().join("state.json")).unwrap();
    let ws_id = ws.workspace_id();
    let muts = ws.explorer_mutations().unwrap();

    // 1. Inspect target, then concurrently replace the file on disk (new file_id).
    let prepared = muts
        .inspect_explorer_target(ws_id, Path::new("nota.txt"))
        .unwrap();
    fs::remove_file(&file_path).unwrap();
    fs::write(&file_path, "v1").unwrap();
    assert_eq!(
        execute_explorer_mutation_sync(
            muts,
            ws_id,
            ExplorerDialogKind::Rename { target: prepared },
            vec!["nuevo.txt".into()],
        ),
        Err(ExplorerMutationError::Conflict)
    );
    assert!(file_path.is_file());
    assert!(!project_root.join("nuevo.txt").exists());

    // 2. Re-inspect, then concurrently rename case-only on disk (nota.txt -> NOTA.txt).
    let prepared_case = muts
        .inspect_explorer_target(ws_id, Path::new("nota.txt"))
        .unwrap();
    let upper_path = project_root.join("NOTA.txt");
    fs::rename(&file_path, &upper_path).unwrap();
    assert_eq!(
        execute_explorer_mutation_sync(
            muts,
            ws_id,
            ExplorerDialogKind::ConfirmRemove {
                target: prepared_case,
                affected_tabs: 0,
            },
            vec![],
        ),
        Err(ExplorerMutationError::Conflict)
    );
    assert!(
        ws.entries(Path::new(""))
            .unwrap()
            .iter()
            .any(|e| e.name == "NOTA.txt")
    );
}

#[test]
fn acceptance_deferred_worker_preserves_posterior_edits_and_locks_ambiguous_paths() {
    let mut tabs = TabManager::new();
    let (edited_id, _) = tabs.open_tab(
        "nota.txt",
        Some(PathBuf::from("src/nota.txt")),
        Some("base".into()),
        false,
    );
    let (clean_id, _) = tabs.open_tab(
        "limpio.txt",
        Some(PathBuf::from("src/limpio.txt")),
        Some("ok".into()),
        false,
    );
    let mut ed_edited = EditorModel::from_text("base");
    let ed_clean = EditorModel::from_text("ok");

    let mut snapshots = HashMap::new();
    snapshots.insert(
        edited_id,
        (
            tabs.tab(edited_id).unwrap().model_generation,
            ed_edited.revision(),
        ),
    );
    snapshots.insert(
        clean_id,
        (
            tabs.tab(clean_id).unwrap().model_generation,
            ed_clean.revision(),
        ),
    );

    let mut active_lock = Some(ActiveExplorerMutation {
        workspace: (WorkspaceId(10), 1),
        op_seq: 42,
        locked_paths: vec![PathBuf::from("src")],
        tab_snapshots: snapshots.clone(),
    });
    let locked = &active_lock.as_ref().unwrap().locked_paths;
    assert!(locks_path_or_case_ambiguous(
        locked,
        Path::new("src/nota.txt")
    ));
    assert!(locks_path_or_case_ambiguous(
        locked,
        Path::new("SRC/NOTA.txt")
    ));

    // User edits src/nota.txt while worker is deferred.
    ed_edited.insert_text("posterior ").unwrap();
    tabs.set_dirty_status(edited_id, ed_edited.is_dirty());

    // Worker finishes removal of `src`: only clean, unchanged tab closes; dirty tab stays intact.
    let (closed, preserved) = tabs.close_clean_tabs_for_removed(Path::new("src"), |tab| {
        let (live_rev, live_dirty) = if tab.id == edited_id {
            (ed_edited.revision(), ed_edited.is_dirty())
        } else {
            (ed_clean.revision(), ed_clean.is_dirty())
        };
        if live_dirty || tab.is_saving {
            return false;
        }
        snapshots
            .get(&tab.id)
            .is_some_and(|&(doc_gen, rev)| tab.model_generation == doc_gen && live_rev == rev)
    });
    assert_eq!(closed, vec![clean_id]);
    assert_eq!(preserved, 1);
    assert!(tabs.tab(edited_id).is_some());
    assert_eq!(ed_edited.text(), "posterior base");

    // Stale completion on a switched workspace still releases the active lock.
    let resolved = take_explorer_mutation_on_completion(
        &mut active_lock,
        Some((WorkspaceId(11), 2)),
        43,
        (WorkspaceId(10), 1),
        42,
    );
    assert!(resolved.is_none());
    assert!(active_lock.is_none());
}

#[test]
fn acceptance_case_only_rename_preserves_tab_history_selection_and_protects_siblings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("case-only-rename");
    fs::create_dir_all(&root).unwrap();

    let ws = DesktopWorkspace::open(&root, tmp.path().join("state.json")).unwrap();
    let ws_id = ws.workspace_id();
    let muts = ws.explorer_mutations().unwrap();

    // 1. Create nota.txt, edit with history, save cleanly, and select in ExplorerState.
    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), false).unwrap(),
        vec!["nota.txt".into()],
    )
    .unwrap();
    let mut editor = EditorModel::from_text("uno\n");
    editor.insert_text("dos ").unwrap();
    assert_eq!(editor.text(), "dos uno\n");
    ws.save(Path::new("nota.txt"), "", editor.text().to_string())
        .unwrap();
    editor.mark_saved().unwrap();
    assert!(!editor.is_dirty());

    let mut tabs = TabManager::new();
    let (tab_id, created) = tabs.open_tab(
        "nota.txt",
        Some(PathBuf::from("nota.txt")),
        Some(editor.text().to_string()),
        false,
    );
    assert!(created);
    let doc_gen = tabs.tab(tab_id).unwrap().model_generation;

    let mut explorer = ExplorerState::new(ws.workspace_name());
    explorer.apply_directory_listing(
        Path::new(""),
        ws.entries(Path::new("")).unwrap(),
        Vec::new(),
    );
    explorer.selected_path = Some(PathBuf::from("nota.txt"));

    // Rename nota.txt -> Nota.txt must be allowed by check_ambiguous_explorer_rename.
    assert!(
        check_ambiguous_explorer_rename(&tabs, Path::new("nota.txt"), Path::new("Nota.txt"))
            .is_none()
    );
    let nota_target = muts
        .inspect_explorer_target(ws_id, Path::new("nota.txt"))
        .unwrap();
    let renamed = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::Rename {
            target: nota_target,
        },
        vec!["Nota.txt".into()],
    )
    .expect("case-only rename nota.txt -> Nota.txt");
    let ExplorerChange::Renamed { from, to, .. } = renamed.change else {
        panic!("expected Renamed");
    };

    // Real directory enumeration must reflect exact final name `Nota.txt`.
    let live_entries = ws.entries(Path::new("")).unwrap();
    assert!(live_entries.iter().any(|e| e.name == "Nota.txt"));
    assert!(!live_entries.iter().any(|e| e.name == "nota.txt"));

    // Apply to TabManager and ExplorerState: TabId, buffer, history, and selection stay intact.
    let updated =
        tabs.apply_explorer_rename_matching(&from, &to, |t| t.model_generation == doc_gen);
    assert_eq!(updated, vec![tab_id]);
    explorer.apply_rename(&from, &to);

    assert_eq!(tabs.active, Some(tab_id));
    assert_eq!(tabs.tabs.len(), 1);
    assert_eq!(
        tabs.tab(tab_id).unwrap().relative_path.as_deref(),
        Some(Path::new("Nota.txt"))
    );
    assert_eq!(tabs.tab(tab_id).unwrap().title, "Nota.txt");
    assert_eq!(editor.text(), "dos uno\n");
    assert!(editor.undo().unwrap());
    assert_eq!(editor.text(), "uno\n");
    assert!(editor.redo().unwrap());
    assert_eq!(editor.text(), "dos uno\n");
    assert_eq!(
        explorer.selected_path.as_deref(),
        Some(Path::new("Nota.txt"))
    );
    assert!(explorer.visible_rows.iter().any(|r| r.name == "Nota.txt"));

    // 2. Folder case-only rename (`carpeta` -> `Carpeta`) with open documents inside.
    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::new(), true).unwrap(),
        vec!["carpeta".into(), "sub".into()],
    )
    .unwrap();
    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::from("carpeta"), false).unwrap(),
        vec!["doc.txt".into()],
    )
    .unwrap();
    execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::prepare_create(muts, ws_id, PathBuf::from("carpeta/sub"), false)
            .unwrap(),
        vec!["otro.txt".into()],
    )
    .unwrap();
    ws.save(Path::new("carpeta/doc.txt"), "", "contenido doc".into())
        .unwrap();

    let (doc_tab, _) = tabs.open_tab(
        "doc.txt",
        Some(PathBuf::from("carpeta/doc.txt")),
        Some("contenido doc".into()),
        false,
    );
    let (otro_tab, _) = tabs.open_tab(
        "otro.txt",
        Some(PathBuf::from("carpeta/sub/otro.txt")),
        Some(String::new()),
        false,
    );
    let doc_gen = tabs.tab(doc_tab).unwrap().model_generation;
    let otro_gen = tabs.tab(otro_tab).unwrap().model_generation;
    explorer.apply_directory_listing(
        Path::new(""),
        ws.entries(Path::new("")).unwrap(),
        Vec::new(),
    );
    explorer.expand_dir(Path::new("carpeta"));
    explorer.selected_path = Some(PathBuf::from("carpeta/doc.txt"));

    assert!(
        check_ambiguous_explorer_rename(&tabs, Path::new("carpeta"), Path::new("Carpeta"))
            .is_none()
    );
    let folder_target = muts
        .inspect_explorer_target(ws_id, Path::new("carpeta"))
        .unwrap();
    let folder_renamed = execute_explorer_mutation_sync(
        muts,
        ws_id,
        ExplorerDialogKind::Rename {
            target: folder_target,
        },
        vec!["Carpeta".into()],
    )
    .expect("case-only rename carpeta -> Carpeta");
    let ExplorerChange::Renamed {
        from: f_from,
        to: f_to,
        ..
    } = folder_renamed.change
    else {
        panic!("expected Renamed");
    };
    let root_entries = ws.entries(Path::new("")).unwrap();
    assert!(root_entries.iter().any(|e| e.name == "Carpeta"));
    assert!(!root_entries.iter().any(|e| e.name == "carpeta"));
    assert!(
        ws.entries(Path::new("Carpeta"))
            .unwrap()
            .iter()
            .any(|e| e.name == "doc.txt")
    );
    let updated_folder_tabs = tabs.apply_explorer_rename_matching(&f_from, &f_to, |t| {
        (t.id == doc_tab && t.model_generation == doc_gen)
            || (t.id == otro_tab && t.model_generation == otro_gen)
    });
    assert_eq!(updated_folder_tabs, vec![doc_tab, otro_tab]);
    explorer.apply_rename(&f_from, &f_to);
    assert_eq!(
        tabs.tab(doc_tab).unwrap().relative_path.as_deref(),
        Some(Path::new("Carpeta/doc.txt"))
    );
    assert_eq!(
        tabs.tab(otro_tab).unwrap().relative_path.as_deref(),
        Some(Path::new("Carpeta/sub/otro.txt"))
    );
    assert_eq!(
        explorer.selected_path.as_deref(),
        Some(Path::new("Carpeta/doc.txt"))
    );
    assert_eq!(
        ws.read(Path::new("Carpeta/doc.txt")).unwrap().text,
        "contenido doc"
    );

    // 3. Case-sensitive directory keeps other distinct entries protected.
    let cs_root = tmp.path().join("cs-case-only-protected");
    fs::create_dir_all(&cs_root).unwrap();
    enable_windows_case_sensitivity(&cs_root);
    fs::write(cs_root.join("nota.txt"), "lower").unwrap();
    fs::write(cs_root.join("NOTA.txt"), "upper").unwrap();
    fs::write(cs_root.join("otra.txt"), "otra").unwrap();

    let cs_ws = DesktopWorkspace::open(&cs_root, tmp.path().join("cs_state.json")).unwrap();
    let cs_id = cs_ws.workspace_id();
    let cs_muts = cs_ws.explorer_mutations().unwrap();
    let mut cs_tabs = TabManager::new();
    let (cs_lower, _) = cs_tabs.open_tab(
        "nota.txt",
        Some(PathBuf::from("nota.txt")),
        Some("lower".into()),
        false,
    );
    let (cs_upper, _) = cs_tabs.open_tab(
        "NOTA.txt",
        Some(PathBuf::from("NOTA.txt")),
        Some("upper".into()),
        false,
    );
    let (cs_otra, _) = cs_tabs.open_tab(
        "otra.txt",
        Some(PathBuf::from("otra.txt")),
        Some("otra".into()),
        false,
    );
    // Sibling NOTA.txt blocks renaming nota.txt -> Nota.txt.
    assert!(
        check_ambiguous_explorer_rename(&cs_tabs, Path::new("nota.txt"), Path::new("Nota.txt"))
            .is_some()
    );
    // Unrelated otra.txt -> Otra.txt succeeds while nota.txt and NOTA.txt remain untouched.
    assert!(
        check_ambiguous_explorer_rename(&cs_tabs, Path::new("otra.txt"), Path::new("Otra.txt"))
            .is_none()
    );
    let otra_target = cs_muts
        .inspect_explorer_target(cs_id, Path::new("otra.txt"))
        .unwrap();
    let otra_renamed = execute_explorer_mutation_sync(
        cs_muts,
        cs_id,
        ExplorerDialogKind::Rename {
            target: otra_target,
        },
        vec!["Otra.txt".into()],
    )
    .unwrap();
    let ExplorerChange::Renamed {
        from: o_from,
        to: o_to,
        ..
    } = otra_renamed.change
    else {
        panic!("expected Renamed");
    };
    assert_eq!(cs_tabs.apply_explorer_rename(&o_from, &o_to), vec![cs_otra]);
    assert_eq!(
        cs_tabs.tab(cs_lower).unwrap().relative_path.as_deref(),
        Some(Path::new("nota.txt"))
    );
    assert_eq!(
        cs_tabs.tab(cs_upper).unwrap().relative_path.as_deref(),
        Some(Path::new("NOTA.txt"))
    );
    assert_eq!(
        cs_tabs.tab(cs_otra).unwrap().relative_path.as_deref(),
        Some(Path::new("Otra.txt"))
    );
    let cs_entries = cs_ws.entries(Path::new("")).unwrap();
    assert!(cs_entries.iter().any(|e| e.name == "nota.txt"));
    assert!(cs_entries.iter().any(|e| e.name == "NOTA.txt"));
    assert!(cs_entries.iter().any(|e| e.name == "Otra.txt"));
}
