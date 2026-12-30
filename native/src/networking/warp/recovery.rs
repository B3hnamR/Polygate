//! Repair only an unexpectedly exited slot. Never register a new identity
//! or select a different gateway route from a background restart.
use super::*;

enum Decision {
    Stop,
    Busy,
    Start(Setup, oneshot::Receiver<()>),
}

fn enabled(settings: &Value, index: usize) -> bool {
    settings
        .pointer("/warp/engine")
        .and_then(Value::as_str)
        .unwrap_or("embedded")
        == "embedded"
        && index
            < settings
                .pointer("/warp/pool")
                .and_then(Value::as_u64)
                .unwrap_or(2)
                .clamp(1, 4) as usize
        && settings["routes"].as_array().is_some_and(|r| {
            r.iter()
                .any(|r| r["id"] == ROUTE_ID && r["enabled"] == true && r["paused"] != true)
        })
}

fn claim(rt: &mut WarpState, epoch: u64, index: usize, settings: &Value) -> Decision {
    if rt.epoch != epoch
        || !enabled(settings, index)
        || rt.tunnels.values().any(|t| t.index == index)
    {
        return Decision::Stop;
    }
    match Setup::claim(rt, false) {
        Some((setup, cancel)) => Decision::Start(setup, cancel),
        None => Decision::Busy,
    }
}

fn delay(retries: u8) -> Duration {
    Duration::from_secs((5_u64 << retries.min(5)).min(120))
}

pub(super) fn schedule(root: PathBuf, epoch: u64, index: usize, mut retries: u8) {
    tokio::spawn(async move {
        let mut wait = delay(retries);
        while retries < 6 {
            tokio::time::sleep(wait).await;
            let Some(settings) = crate::storage::load_settings(&root) else {
                return;
            };
            let decision = {
                let Ok(mut rt) = runtime().lock() else { return };
                claim(&mut rt, epoch, index, &settings)
            };
            let (setup, mut cancel) = match decision {
                Decision::Stop => return,
                Decision::Busy => {
                    wait = delay(0);
                    continue;
                }
                Decision::Start(s, c) => (s, c),
            };
            let file = identity_file(&root, index);
            if !valid_identity(&file) {
                return;
            }
            let Ok(helper) = resolve_usque(helper_path_cfg(&settings)) else {
                return;
            };
            let avoid = match runtime().lock() {
                Ok(rt) if setup.owns(&rt) => rt.tunnels.keys().copied().collect(),
                _ => return,
            };
            let Ok(port) = free_port(base_port(&settings).saturating_add(index as u16), &avoid)
            else {
                return;
            };
            let endpoint = settings
                .pointer("/warp/endpoint")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mode = settings
                .pointer("/warp/split")
                .and_then(Value::as_str)
                .unwrap_or("auto");
            let Some(result) = stage(
                &mut cancel,
                start_one_tunnel(&helper, &file, index, port, endpoint, mode),
            )
            .await
            else {
                return;
            };
            retries += 1;
            let _publishing = publication();
            let Some(current) = crate::storage::load_settings(&root) else {
                return;
            };
            if !enabled(&current, index)
                || current["warp"] != settings["warp"]
                || base_port(&current) != base_port(&settings)
            {
                return;
            }
            let Ok(mut rt) = runtime().lock() else { return };
            if !setup.owns(&rt) {
                return;
            }
            match result {
                Err(error) => {
                    rt.last_error = error;
                    if rt.tunnels.is_empty() {
                        rt.state = "error".into();
                    }
                    wait = delay(retries);
                }
                Ok(tunnel) => {
                    rt.working_split = Some(tunnel.split);
                    rt.egress = tunnel.egress.clone();
                    rt.tunnels.insert(port, tunnel);
                    rt.state = "connected".into();
                    rt.progress_percent = 100;
                    rt.progress_stage = "connected".into();
                    rt.progress_message = "Cloudflare WARP is connected".into();
                    drop(rt);
                    monitor(root, epoch, port, retries);
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> Value {
        json!({"warp":{"engine":"embedded","pool":1},"routes":[{"id":"warp","enabled":true}]})
    }

    #[test]
    fn warp_busy_repair_waits_then_admits_one_missing_slot() {
        let mut rt = WarpState {
            busy: true,
            ..Default::default()
        };
        let settings = config();
        for _ in 0..2 {
            assert!(matches!(claim(&mut rt, 0, 0, &settings), Decision::Busy));
            assert_eq!(delay(0).as_secs(), 5);
        }
        rt.busy = false;
        let Decision::Start(s, _cancel) = claim(&mut rt, 0, 0, &settings) else {
            panic!()
        };
        let setup = std::mem::ManuallyDrop::new(s);
        assert!(matches!(claim(&mut rt, 0, 0, &settings), Decision::Busy));
        assert!(setup.owns(&rt));
        rt.tunnels.insert(
            40000,
            WarpTunnel {
                port: 40000,
                index: 0,
                endpoint: String::new(),
                split: false,
                egress: None,
                started_at: 1,
                child: None,
            },
        );
        setup.finish(&mut rt);
        assert!(matches!(claim(&mut rt, 0, 0, &settings), Decision::Stop));
        assert_eq!(rt.tunnels.len(), 1);
        assert_eq!(delay(6).as_secs(), 120);
    }

    #[test]
    fn warp_queued_repair_stops_on_disable_pause_epoch_or_pool_reduction() {
        for scenario in ["disable", "stop", "pause", "off", "resize"] {
            let mut s = config();
            let mut rt = WarpState {
                busy: true,
                ..Default::default()
            };
            assert!(matches!(claim(&mut rt, 0, 0, &s), Decision::Busy));
            let mut index = 0;
            match scenario {
                "disable" => s["warp"]["engine"] = json!("disabled"),
                "pause" => s["routes"][0]["paused"] = json!(true),
                "off" => s["routes"][0]["enabled"] = json!(false),
                "stop" => rt.stop(),
                _ => index = 1,
            }
            rt.busy = false;
            assert!(matches!(claim(&mut rt, 0, index, &s), Decision::Stop));
            assert!(rt.tunnels.is_empty() && !rt.busy);
        }
    }
}
