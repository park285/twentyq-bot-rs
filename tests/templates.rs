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

    async fn seed_v1_templates(path: &Path) {
        use templates::{Entry, Key, Scope};
        use templates_sqlite::{Operation, SqliteStore};

        let mut bundle =
            message_templates::defaults(include_str!("../assets/game-messages.yml")).unwrap();
        bundle.contract_id = "twentyq/ko/v1".into();
        bundle
            .entries
            .retain(|entry| entry.key.name != "topic.category_path");
        bundle.entries.extend([
            Entry {
                key: Key::new("start.intro", "ko", "plain"),
                scope: Scope::Global,
                body: "전역 시작 안내".into(),
            },
            Entry {
                key: Key::new("error.single_question", "ko", "plain"),
                scope: Scope::Room("81".into()),
                body: "방별 한 문항 {prefix}".into(),
            },
        ]);
        let store = SqliteStore::create(
            path,
            message_templates::v1_contract().unwrap(),
            bundle,
            Operation {
                id: "v1-init".into(),
                expected_generation: 0,
                actor: "tester".into(),
                reason: "seed v1".into(),
            },
        )
        .await
        .unwrap();
        store.close().await.unwrap();
    }

    async fn check_migrated_v2(path: &Path) {
        let snapshot = message_templates::load(path).await.unwrap();
        let room_81 = snapshot.for_room("81", "ko", "plain");
        let room_82 = snapshot.for_room("82", "ko", "plain");
        assert_eq!(
            room_81.render_key("start.intro", &()).unwrap(),
            "전역 시작 안내"
        );
        assert_eq!(
            room_82.render_key("start.intro", &()).unwrap(),
            "전역 시작 안내"
        );
        assert_eq!(
            room_81
                .render_key(
                    "error.single_question",
                    &serde_json::json!({"prefix": "/스자"})
                )
                .unwrap(),
            "방별 한 문항 /스자"
        );
        assert_eq!(
            room_81
                .render_key(
                    "topic.category_path",
                    &serde_json::json!({"parent": "장소", "subcategory": "자연·지역"}),
                )
                .unwrap(),
            "장소 → 자연·지역"
        );
    }

    async fn read_v1(path: &Path) -> (i64, templates::Bundle) {
        let store =
            templates_sqlite::SqliteStore::open(path, message_templates::v1_contract().unwrap())
                .await
                .unwrap();
        let generation = store.status().await.unwrap().stored_generation;
        let bundle = store.snapshot().bundle().clone();
        store.close().await.unwrap();
        (generation, bundle)
    }

    #[tokio::test]
    async fn migrate_upgrades_v1_templates_while_preserving_overrides() {
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let v1_path = temp.path().join("private/templates-v1.db");
        let v2_path = temp.path().join("private/templates.db");
        seed_v1_templates(&v1_path).await;
        let v1_before = read_v1(&v1_path).await;
        assert!(message_templates::load(&v1_path).await.is_err());

        let v2_arg = v2_path.to_str().unwrap();
        let migrated = success(
            &v1_path,
            &["migrate", v2_arg, "mig-01", "operator", "upgrade to v2"],
        );
        assert_eq!(migrated["generation"], 1);
        assert_eq!(migrated["operation_id"], "mig-01");
        assert_eq!(read_v1(&v1_path).await, v1_before);
        assert!(
            !invoke(
                &v1_path,
                &["migrate", v2_arg, "mig-02", "operator", "duplicate target"]
            )
            .status
            .success()
        );
        let v2_again = temp.path().join("private/templates-v2-again.db");
        assert!(
            !invoke(
                &v2_path,
                &[
                    "migrate",
                    v2_again.to_str().unwrap(),
                    "mig-03",
                    "operator",
                    "already v2"
                ]
            )
            .status
            .success()
        );
        check_migrated_v2(&v2_path).await;
    }

    fn v1_base_bundle() -> templates::Bundle {
        let mut bundle =
            message_templates::defaults(include_str!("../assets/game-messages.yml")).unwrap();
        bundle.contract_id = "twentyq/ko/v1".into();
        bundle
            .entries
            .retain(|entry| entry.key.name != "topic.category_path");
        bundle
    }

    fn assert_migrate_fails_without_in_use(source: &Path, args: &[&str]) {
        let output = invoke(source, args);
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("InUse"), "{args:?}: {stderr}");
    }

    #[tokio::test]
    async fn migrate_rejects_bad_arguments_and_existing_targets_before_opening_source() {
        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        let v1_path = dir.join("templates-v1.db");
        seed_v1_templates(&v1_path).await;
        let standalone_v1 = dir.join("standalone-v1.db");
        std::fs::copy(&v1_path, &standalone_v1).unwrap();
        let standalone_target = dir.join("existing-v2.db");
        std::fs::write(&standalone_target, b"occupied").unwrap();
        let wal_target = dir.join("wal-v2.db");
        std::fs::write(dir.join("wal-v2.db-wal"), b"wal").unwrap();

        let same = standalone_v1.to_str().unwrap();
        let existing = standalone_target.to_str().unwrap();
        assert_migrate_fails_without_in_use(
            &standalone_v1,
            &["migrate", same, "m1", "op", "same path"],
        );
        assert_migrate_fails_without_in_use(
            &standalone_v1,
            &["migrate", existing, "m2", "op", "existing target"],
        );
        assert!(!dir.join("standalone-v1.db.lock").exists());
        assert_eq!(std::fs::read(&standalone_target).unwrap(), b"occupied");

        let held = templates_sqlite::SqliteStore::open(
            &v1_path,
            message_templates::v1_contract().unwrap(),
        )
        .await
        .unwrap();
        let fresh = dir.join("fresh-v2.db");
        let game = dir.join("game.db");
        for args in [
            ["migrate", existing, "m3", "op", "existing"],
            ["migrate", wal_target.to_str().unwrap(), "m4", "op", "wal"],
            ["migrate", "relative-v2.db", "m5", "op", "relative"],
            ["migrate", game.to_str().unwrap(), "m6", "op", "game.db"],
            ["migrate", fresh.to_str().unwrap(), "   ", "op", "blank id"],
            ["migrate", fresh.to_str().unwrap(), "m7", "", "blank actor"],
            ["migrate", fresh.to_str().unwrap(), "m8", "op", "   "],
        ] {
            assert_migrate_fails_without_in_use(&v1_path, &args);
        }
        held.close().await.unwrap();
    }

    #[tokio::test]
    async fn migrate_uses_active_generation_after_rollback() {
        use templates::{Entry, Key, Scope};
        use templates_sqlite::{Operation, SqliteStore};

        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        let v1_path = dir.join("rollback-v1.db");
        seed_v1_templates(&v1_path).await;
        let store = SqliteStore::open(&v1_path, message_templates::v1_contract().unwrap())
            .await
            .unwrap();
        let mut gen2 = store.snapshot().bundle().clone();
        gen2.id = "gen2".into();
        gen2.entries.push(Entry {
            key: Key::new("start.intro", "ko", "plain"),
            scope: Scope::Room("99".into()),
            body: "롤백될 문구".into(),
        });
        let op2 = Operation {
            id: "v1-gen2".into(),
            expected_generation: 1,
            actor: "tester".into(),
            reason: "add room 99".into(),
        };
        store.publish(op2, gen2).await.unwrap();
        let undo = Operation {
            id: "v1-undo".into(),
            expected_generation: 2,
            actor: "tester".into(),
            reason: "restore gen 1".into(),
        };
        store.rollback(undo, 1).await.unwrap();
        store.close().await.unwrap();

        let v2_path = dir.join("rollback-v2.db");
        success(
            &v1_path,
            &["migrate", v2_path.to_str().unwrap(), "mig-rb", "op", "rb"],
        );
        let snap = message_templates::load(&v2_path).await.unwrap();
        assert_eq!(
            snap.for_room("99", "ko", "plain")
                .render_key("start.intro", &())
                .unwrap(),
            "전역 시작 안내"
        );
    }

    #[tokio::test]
    async fn migrate_rejects_unsupported_scopes_without_creating_target() {
        use templates::{Entry, Key, Scope};
        use templates_sqlite::{Operation, SqliteStore};

        let _isolation = CLI_PROCESS.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        let bad_v1 = dir.join("channel-v1.db");
        let mut bad_bundle = v1_base_bundle();
        bad_bundle.entries.push(Entry {
            key: Key::new("start.intro", "ko", "plain"),
            scope: Scope::Channel("c1".into()),
            body: "채널 문구".into(),
        });
        let bad_store = SqliteStore::create(
            &bad_v1,
            message_templates::v1_contract().unwrap(),
            bad_bundle,
            Operation {
                id: "bad-init".into(),
                expected_generation: 0,
                actor: "tester".into(),
                reason: "seed channel".into(),
            },
        )
        .await
        .unwrap();
        bad_store.close().await.unwrap();
        let blocked_v2 = dir.join("blocked-v2.db");
        let args = [
            "migrate",
            blocked_v2.to_str().unwrap(),
            "mig-bad",
            "op",
            "bad",
        ];
        assert!(!invoke(&bad_v1, &args).status.success());
        assert!(!blocked_v2.exists());
    }
}
