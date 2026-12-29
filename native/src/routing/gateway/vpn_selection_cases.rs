// Only synthetic region records. Never start tunnels in these cases.
#[tokio::test]
async fn manual_groups_keep_pins_skip_tried_and_separate_provider_readiness() {
    use super::native_psiphon as psi;
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    for (group, ids) in [
        ("psiphon", ["DE", "NL", "FR"]),
        ("surfshark", ["de-fra", "nl-ams", "za-jnb"]),
    ] {
        let mut settings = json!({(group):{"enabled":true,"regions":ids,"renew":false}});
        assert_eq!(
            super::native_exit_resolver::exit_group_of(&settings, group),
            Some(group)
        );
        let psiphon = group == "psiphon";
        let install = |rows| {
            if psiphon {
                psi::set_test_instances(rows)
            } else {
                native_surfshark::set_test_instances(rows)
            }
        };
        let pick = |s: &serde_json::Value, t: &HashSet<String>, scope| {
            if psiphon {
                psi::pick_exit(s, t, scope)
            } else {
                native_surfshark::pick_exit(s, t, scope)
            }
        };
        let ready = |s: &serde_json::Value, sc| {
            super::native_route_dispatch::group_ready_count(s, group, sc)
        };
        let why = |s: &serde_json::Value, sc| {
            super::native_route_dispatch::group_unavailable_reason(s, group, sc)
        };
        let regions = |sc| {
            if psiphon {
                psi::regions_for(sc)
            } else {
                native_surfshark::regions_for(sc)
            }
        };
        let rows: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                (
                    id.to_string(),
                    4100 + i as u16,
                    format!("192.0.2.{}", i + 1),
                )
            })
            .collect();
        let none = HashSet::new();
        let scope = ExitScope::OpenCode;
        install(vec![]);
        assert!(pick(&settings, &none, scope).is_none());
        assert!(why(&settings, scope).contains("not connected"));
        install(rows[..2].to_vec());
        assert!(
            pick(
                &settings,
                &HashSet::from([ids[0].into(), ids[1].into()]),
                scope
            )
            .is_none()
        );
        for _ in 0..6 {
            assert_ne!(pick(&settings, &none, scope).unwrap().region, ids[2]);
        }
        install(rows.clone());
        for row in &rows {
            assert!(regions(scope).contains(row));
        }
        assert!(!regions(scope).iter().any(|r| r.0 == "XX"));
        let cycle = |s: &serde_json::Value, sc| {
            (0..6)
                .map(|_| pick(s, &none, sc).unwrap().region)
                .collect::<Vec<_>>()
        };
        let picks = cycle(&settings, scope);
        assert_eq!(&picks[..3], ids);
        assert_eq!(picks[..3], picks[3..]);
        settings[group]["mode"] = json!("single");
        settings[group]["pinned"] = json!(ids[1]);
        assert!(cycle(&settings, scope).iter().all(|id| id == ids[1]));
        let ip = &rows[1].2;
        let now = now_ms();
        settings[group]["spent"] = json!({(ip):now+60000});
        assert!(pick(&settings, &none, scope).is_none());
        assert!(why(&settings, scope).contains(ids[1]));
        assert_eq!(ready(&settings, scope), 0);
        settings[group]["mode"] = json!("spread");
        assert_eq!(ready(&settings, scope), 2);
        assert!(!cycle(&settings, scope).contains(&ids[1].to_owned()));
        for sc in [ExitScope::Other, ExitScope::Kilo] {
            assert_eq!(ready(&settings, sc), 3);
            assert!(cycle(&settings, sc).contains(&ids[1].to_owned()));
        }
        settings[group]["skip"] = json!(false);
        assert!(cycle(&settings, scope).contains(&ids[1].to_owned()));
        settings[group]["skip"] = json!(true);
        settings[group]["spent"][ip] = json!(now - 1000);
        assert_eq!(spent_until_for(&settings, group, ip, now), 0);
        assert_eq!(ready(&settings, scope), 3);
    }
}

#[tokio::test]
async fn idle_psiphon_settings_validate_and_keep_reported_and_chosen_regions_distinct() {
    use super::native_psiphon as psi;
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    psi::clear_test_instances();
    let (state, _dir) = make_test_state(json!({"providers":[],"routes":[],"enabled":true})).await;
    let root = &state.backend.state_dir;
    let saved = || crate::storage::load_settings(root).unwrap();
    assert_eq!(psi::status(&saved())["config"]["renew"], true);
    let update = |patch| psi::apply_settings(&state, patch);
    assert_eq!(update(json!({"regions":["DE","germany"]})).0, 400);
    assert_eq!(update(json!({"mode":"fast"})).0, 400);
    for n in [25, 60] {
        let codes: Vec<_> = (0..n)
            .map(|i| format!("{}{}", (b'A' + i / 26) as char, (b'A' + i % 26) as char))
            .collect();
        assert_eq!(update(json!({"regions":codes})).0, 200);
        assert_eq!(saved()["psiphon"]["regions"], json!(codes));
    }
    assert_eq!(
        update(json!({"regions":["de","rs"],"mode":"single","pinned":"JP"})).0,
        200
    );
    assert_eq!(saved()["psiphon"]["pinned"], "DE");
    assert_eq!(psi::renew(&state, "RS").await.0, 409);
    assert_eq!(psi::renew(&state, "JP").await.0, 400);
    let report = |codes: &str, replace| {
        psi::save_available_regions(
            root,
            &codes
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            replace,
        )
    };
    report("AT AU DE LT NL RO RS", false);
    report("DE NL", false);
    assert_eq!(
        saved()["psiphon"]["available"],
        json!(["AT", "AU", "DE", "LT", "NL", "RO", "RS"])
    );
    report("BE DE", false);
    assert_eq!(saved()["psiphon"]["available"][2], "BE");
    report("DE NL SE", true);
    assert_eq!(saved()["psiphon"]["available"], json!(["DE", "NL", "SE"]));
    assert_eq!(
        psi::status(&saved())["available"],
        json!(["DE", "NL", "RS", "SE"])
    );
}

#[tokio::test]
async fn surfshark_catalog_edits_preserve_selection_until_a_valid_refresh() {
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    native_surfshark::clear_test_instances();
    let (state, _dir) = make_test_state(json!({"providers":[],"routes":[],"enabled":true})).await;
    let root = &state.backend.state_dir;
    let saved = || crate::storage::load_settings(root).unwrap()["surfshark"].clone();
    let apply = |body| native_surfshark::apply_settings(&state, body);
    let many: Vec<_> = (0..140).map(|i| format!("xx-{i:03}")).collect();
    let mut servers: Vec<_> = many.iter().map(|id| json!({"id":id})).collect();
    servers.extend([
        json!({"id":"de-fra"}),
        json!({"id":"nl-ams"}),
        json!({"id":"za-jnb"}),
    ]);
    assert!(native_surfshark::store_catalog(root, servers));
    assert_eq!(apply(json!({"regions":["DE-FRA","bad location!"]})).0, 400);
    assert_eq!(apply(json!({"regions":many})).0, 200);
    assert_eq!(saved()["regions"], json!(many));
    let before = saved();
    assert_eq!(
        apply(json!({"mode":"single","regions":["xx-retired"]})).0,
        400
    );
    assert_eq!(saved(), before);
    assert_eq!(
        apply(json!({"regions":["DE-FRA","nl-ams"],"mode":"single","pinned":"ZA-JNB"})).0,
        200
    );
    assert_eq!(saved()["regions"], json!(["de-fra", "nl-ams"]));
    assert_eq!(saved()["pinned"], "de-fra");
    assert_eq!(
        apply(json!({"regions":["de-fra","za-jnb"],"pinned":"za-jnb"})).0,
        200
    );
    let old = saved();
    assert!(!native_surfshark::store_catalog(root, vec![]));
    assert_eq!(saved(), old);
    let fresh = vec![json!({"id":"de-fra"}), json!({"id":"nl-ams"})];
    assert!(native_surfshark::store_catalog(root, fresh.clone()));
    assert_eq!(saved()["regions"], json!(["de-fra"]));
    assert_eq!(saved()["pinned"], "de-fra");
    assert_eq!(saved()["servers"], json!(fresh));
}

#[tokio::test]
async fn idle_and_explicit_psiphon_stops_respect_the_previous_enabled_route() {
    use super::native_psiphon as psi;
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    psi::clear_test_instances();
    for (enabled, expected) in [(true, "r-prev"), (false, "direct")] {
        let (state, _dir) = make_test_state(json!({
            "providers":[],"routeId":"psiphon","previousRouteId":"r-prev",
            "routes":[{"id":"direct","enabled":true,"kind":"direct"},
                {"id":"r-prev","enabled":enabled,"kind":"relay","url":"https://relay.invalid"},
                {"id":"psiphon","enabled":true,"kind":"proxy","url":"psiphon://local"}]
        }))
        .await;
        let root = &state.backend.state_dir;
        let saved = || crate::storage::load_settings(root).unwrap();
        super::native_vpn_common::ensure_managed_route(
            root,
            "psiphon",
            "Psiphon",
            "psiphon://local",
            false,
            false,
        );
        assert_eq!(saved()["routeId"], "psiphon");
        assert_eq!(saved()["routes"][2]["enabled"], false);
        assert_eq!(psi::disconnect(&state)["ok"], true);
        assert_eq!(saved()["routeId"], expected);
    }
}

#[tokio::test]
async fn disconnected_vpn_configuration_reports_missing_prerequisites() {
    use super::native_psiphon as psi;
    let _lock = VPN_TEST_LOCK.lock().await;
    let _cleanup = ProbeCleanup;
    psi::clear_test_instances();
    native_surfshark::clear_test_instances();
    let (state,_dir)=make_test_state(json!({"providers":[],"routeId":"psiphon",
 "routes":[{"id":"direct","kind":"direct","enabled":true},{"id":"psiphon","kind":"proxy","url":"psiphon://local","enabled":true}],
 "surfshark":{"enabled":true,"regions":[],"servers":[]}})).await;
    let saved = || crate::storage::load_settings(&state.backend.state_dir).unwrap();
    let (_, doc) = native_surfshark::connect(&state).await;
    let installed = super::native_vpn_common::find_wireproxy().is_some();
    let message = if installed {
        "key pair"
    } else {
        "WireGuard client"
    };
    assert!(doc["error"].as_str().unwrap().contains(message));
    if installed {
        crate::storage::update_settings(&state.backend.state_dir, |s| {
            s["surfshark"]["privateKey"] = json!("synthetic");
            Ok::<_, ()>(())
        })
        .unwrap()
        .unwrap();
        let (_, doc) = native_surfshark::connect(&state).await;
        assert!(doc["error"].as_str().unwrap().contains("Update servers"));
    }
    let (_, cfg) = psi::apply_settings(
        &state,
        json!({"regions":["jp","us"],"mode":"single","pinned":"DE"}),
    );
    assert_eq!(cfg["config"]["regions"], json!(["JP", "US"]));
    assert_eq!(cfg["config"]["pinned"], "JP");
    psi::set_test_instances(vec![("JP".into(), 4100, "192.0.2.1".into())]);
    let (_, stopped) = psi::apply_settings(&state, json!({"enabled":false}));
    assert_eq!(psi::live_count(), 0);
    assert_eq!(stopped["route"]["enabled"], false);
    assert_ne!(saved()["routeId"], "psiphon");
}
