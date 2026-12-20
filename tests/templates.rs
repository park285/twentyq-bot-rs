#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Command, Output};

    use serde_json::Value;
    use twentyq::message_templates;

    static CLI_PROCESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn invoke(path: &Path, args: &[&str]) -> Output {
        let (action, tail) = args.split_first().unwrap();
        Command::new(env!("CARGO_BIN_EXE_twentyq-state"))
            .args(["templates", action])
            .arg(path)
            .args(tail)
            .output()
            .unwrap()
    }

    fn success(path: &Path, args: &[&str]) -> Value {
        let output = invoke(path, args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    #[tokio::test]
    async fn missing_corrupt_and_already_installed_files_are_never_reseeded() {
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("private/templates.db");
        assert!(message_templates::load(&path).await.is_err());
        assert!(!path.exists());
        assert!(invoke(&path, &["init"]).status.success());
        assert!(!invoke(&path, &["init"]).status.success());
        assert_eq!(success(&path, &["status"])["stored_generation"], 1);
        std::fs::write(&path, b"damaged").unwrap();
        assert!(message_templates::load(&path).await.is_err());
        assert!(!invoke(&path, &["init"]).status.success());
        assert_eq!(std::fs::read(&path).unwrap(), b"damaged");
    }

    #[tokio::test]
    async fn state_and_template_files_cannot_overlap_even_during_first_install() {
        let _isolation = CLI_PROCESS.lock().await;
        for suffix in ["", "-wal", "-shm", "-journal", ".lock"] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            let state = dir.join(format!("templates.db{suffix}"));
            let path = dir.join("templates.db");
            assert!(twentyq::store::Store::create(&state).await.is_err());
            assert!(!state.exists());
            std::fs::write(&state, b"existing state").unwrap();
            assert!(!invoke(&path, &["init"]).status.success());
            assert_eq!(std::fs::read(&state).unwrap(), b"existing state");
            assert_eq!(path.exists(), suffix.is_empty());
            std::fs::remove_file(&state).unwrap();
            assert!(
                !invoke(&dir.join(format!("game.db{suffix}")), &["init"])
                    .status
                    .success()
            );
            assert!(invoke(&path, &["init"]).status.success());
        }
    }

    #[tokio::test]
    async fn invalid_template_subcommand_arguments_fail_before_opening_database() {
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("private/templates.db");
        assert!(invoke(&path, &["init"]).status.success());
        let store =
            templates_sqlite::SqliteStore::open(&path, message_templates::contract().unwrap())
                .await
                .unwrap();
        for bad in [
            &["status", "unexpected"][..],
            &["operation"][..],
            &["rollback", "1", "op", "actor", "reason", "not-a-number"][..],
        ] {
            let output = invoke(&path, bad);
            assert!(!output.status.success());
            assert!(!String::from_utf8_lossy(&output.stderr).contains("InUse"));
        }
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn links_cannot_redirect_one_database_into_the_other() {
        use std::os::unix::fs::symlink;
        use twentyq::store::Store;
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        let path = dir.join("templates.db");
        message_templates::install(&path).await.unwrap();
        let game = dir.join("game.db");
        let wal = dir.join("templates.db-wal");
        symlink(&wal, &game).unwrap();
        assert!(Store::create(&game).await.is_err());
        assert!(!wal.exists());
        std::fs::remove_file(&game).unwrap();
        symlink(&path, &game).unwrap();
        assert!(Store::open(&game).await.is_err());
        assert!(message_templates::load(&game).await.is_err());
        assert!(!invoke(&game, &["status"]).status.success());
        std::fs::remove_file(&game).unwrap();
        std::fs::hard_link(&path, &game).unwrap();
        assert!(Store::open(&game).await.is_err());
        std::fs::remove_file(game).unwrap();
        assert_eq!(success(&path, &["status"])["stored_generation"], 1);
    }

    #[tokio::test]
    async fn template_reads_never_open_another_databases_companions() {
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        let path = dir.join("templates.db");
        message_templates::install(&path).await.unwrap();
        for suffix in ["-wal", "-shm", "-journal", ".lock"] {
            let other = dir.join(format!("game.db{suffix}"));
            std::fs::copy(&path, &other).unwrap();
            let before = std::fs::read(&other).unwrap();
            assert!(message_templates::load(&other).await.is_err());
            assert!(!invoke(&other, &["status"]).status.success());
            assert!(!other.with_added_extension("lock").exists());
            assert_eq!(std::fs::read(other).unwrap(), before);
        }
    }

    #[tokio::test]
    async fn externally_published_unreachable_scopes_never_reenter_service() {
        use templates::{Entry, Key, Scope};
        use templates_sqlite::{Operation, SqliteStore};
        let _isolation = CLI_PROCESS.lock().await;
        for scope in [Scope::Room(" 81".into()), Scope::Channel("81".into())] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("private/templates.db");
            message_templates::install(&path).await.unwrap();
            let store = SqliteStore::open(&path, message_templates::contract().unwrap())
                .await
                .unwrap();
            let mut bundle = store.bundle_at(1).await.unwrap();
            bundle.id = "external".into();
            bundle.entries.push(Entry {
                key: Key::new("user.anonymous", "ko", "plain"),
                scope,
                body: "방 문구".into(),
            });
            store
                .publish(
                    Operation {
                        id: "external".into(),
                        actor: "tester".into(),
                        reason: "scope".into(),
                        expected_generation: 1,
                    },
                    bundle,
                )
                .await
                .unwrap();
            store.close().await.unwrap();
            assert!(message_templates::load(&path).await.is_err());
            assert!(!invoke(&path, &["status"]).status.success());
            assert_eq!(
                success(&path, &["rollback", "2", "undo", "tester", "recover", "1"])["generation"],
                3
            );
            assert!(
                !invoke(&path, &["rollback", "3", "invalid", "tester", "undo", "2"])
                    .status
                    .success()
            );
            assert_eq!(success(&path, &["status"])["stored_generation"], 3);
        }
    }

    #[tokio::test]
    async fn an_open_owner_excludes_another_process_until_close() {
        use templates_sqlite::SqliteStore;
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("private/templates.db");
        assert!(invoke(&path, &["init"]).status.success());
        let store = SqliteStore::open(&path, message_templates::contract().unwrap())
            .await
            .unwrap();
        let blocked = invoke(&path, &["status"]);
        assert!(!blocked.status.success());
        assert!(String::from_utf8_lossy(&blocked.stderr).contains("InUse"));
        store.close().await.unwrap();
        assert_eq!(success(&path, &["status"])["stored_generation"], 1);
    }

    #[tokio::test]
    async fn template_edits_and_rollback_keep_prior_snapshots_immutable() {
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("private/templates.db");
        message_templates::install(&path).await.unwrap();
        let before = message_templates::load(&path).await.unwrap();
        let file = temp.path().join("edit.txt");
        let name = "error.single_question";
        let text = file.to_str().unwrap();
        let edit = ["set", "1", "one", "operator", "new", name, text, "81"];
        std::fs::write(&file, "변수 누락").unwrap();
        assert!(!invoke(&path, &edit).status.success());
        assert!(success(&path, &["operation", "one"]).is_null());
        std::fs::write(&file, "집중 {prefix}").unwrap();
        for room in [" 81", "81 ", "  ", ""] {
            let mut invalid = edit;
            invalid[7] = room;
            assert!(!invoke(&path, &invalid).status.success());
        }
        let receipt = success(&path, &edit);
        assert_eq!(receipt["generation"], 2);
        assert_eq!(success(&path, &edit), receipt);
        assert_eq!(success(&path, &["operation", "one"]), receipt);
        let stale = ["set", "1", "two", "operator", "late", name, text];
        assert!(!invoke(&path, &stale).status.success());
        let after = message_templates::load(&path).await.unwrap();
        let args = serde_json::json!({"prefix":"{prefix}"});
        let render = |snapshot: &templates_sqlite::Snapshot, room| {
            snapshot
                .for_room(room, "ko", "plain")
                .render_key(name, &args)
                .unwrap()
        };
        assert_eq!(render(&after, "81"), "집중 {prefix}");
        assert_eq!(render(&after, "82"), render(&before, "81"));
        let undo = ["rollback", "2", "undo", "operator", "restore", "1"];
        assert_eq!(success(&path, &undo)["generation"], 3);
        let restored = message_templates::load(&path).await.unwrap();
        assert_eq!(restored.bundle(), before.bundle());
        assert_eq!(render(&after, "81"), "집중 {prefix}");
    }
}
