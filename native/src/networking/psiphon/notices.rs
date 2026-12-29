use super::*;
use crate::gateway::native_vpn_common::EgressInfo;
use uuid::Uuid;

// The same region can reconnect on the same local port before its old
// stderr pipe or a slow trace finishes. Identify the process, not its port.
fn current<'a>(
    rt: &'a mut PsiphonState,
    region: &str,
    generation: Uuid,
) -> Option<&'a mut PsiphonInst> {
    rt.instances
        .get_mut(region)
        .filter(|i| i.generation == generation)
}

fn claim_trace(inst: &mut PsiphonInst, first: bool) -> bool {
    if inst.tracing || (!first && !inst.exit_ip.is_empty()) {
        return false;
    }
    inst.tracing = true;
    true
}

fn finish_trace(region: &str, generation: Uuid, result: Option<EgressInfo>) {
    if let Ok(mut rt) = runtime().lock()
        && let Some(inst) = current(&mut rt, region, generation)
    {
        inst.tracing = false;
        if let Some(eg) = result {
            inst.exit_ip = eg.ip;
            inst.location = eg.loc;
        }
    }
}

pub(super) fn spawn_notice_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    reader: R,
    state_dir: PathBuf,
    region: String,
    port: u16,
    generation: uuid::Uuid,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(notice) = serde_json::from_str::<Value>(&line) else {
                let msg = line.trim();
                if !msg.is_empty()
                    && let Ok(mut rt) = runtime().lock()
                    && let Some(inst) = current(&mut rt, &region, generation)
                    && inst.error.is_empty()
                {
                    inst.error = msg.chars().take(300).collect();
                }
                continue;
            };
            let ntype = notice
                .get("noticeType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let data = notice.get("data").unwrap_or(&Value::Null);
            match ntype {
                "AvailableEgressRegions" => {
                    if runtime()
                        .lock()
                        .is_ok_and(|mut rt| current(&mut rt, &region, generation).is_some())
                        && let Some(arr) = data.get("regions").and_then(Value::as_array)
                    {
                        let regs: Vec<String> = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        save_available_regions(&state_dir, &regs, false);
                    }
                }
                "Tunnels" => {
                    let count = data.get("count").and_then(Value::as_u64).unwrap_or(0);
                    let mut should_trace = false;
                    if let Ok(mut rt) = runtime().lock()
                        && let Some(inst) = current(&mut rt, &region, generation)
                    {
                        if count > 0 {
                            let first = inst.ready_at == 0;
                            inst.state = "ready".to_owned();
                            inst.ready_at = now_ms();
                            inst.error.clear();
                            should_trace = claim_trace(inst, first);
                        } else if inst.state == "ready" {
                            inst.state = "reconnecting".to_owned();
                        }
                    }
                    if should_trace {
                        let reg = region.clone();
                        tokio::spawn(async move {
                            let result = trace_via_socks(port, 20_000).await;
                            finish_trace(&reg, generation, result);
                        });
                    }
                }
                "Error" | "Alert" => {
                    if let Some(msg) = data.get("message").and_then(Value::as_str) {
                        let clipped: String = msg.chars().take(300).collect();
                        if let Ok(mut rt) = runtime().lock()
                            && let Some(inst) = current(&mut rt, &region, generation)
                        {
                            inst.error = clipped;
                        }
                    }
                }
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::native_route_dispatch_tests::VPN_TEST_LOCK;
    use tokio::io::AsyncWriteExt;
    fn install() -> Uuid {
        set_test_instances(vec![("DE".into(), 47100, "192.0.2.1".into())]);
        runtime().lock().unwrap().instances["DE"].generation
    }
    #[tokio::test]
    async fn independent_notice_readers_keep_interleaved_fragments_and_ignore_old_alerts() {
        let _lock = VPN_TEST_LOCK.lock().await;
        let id = install();
        let dir = tempfile::tempdir().unwrap();
        let pipe = || {
            let (write, read) = tokio::io::duplex(512);
            (
                write,
                spawn_notice_reader(read, dir.path().to_owned(), "DE".into(), 47100, id),
            )
        };
        let (mut out, out_task) = pipe();
        let (mut err, err_task) = pipe();
        out.write_all(br#"{"noticeType":"Tunnels","#).await.unwrap();
        tokio::task::yield_now().await;
        err.write_all(
            br#"{"noticeType":"Alert","data":{"message":"stderr"}}
"#,
        )
        .await
        .unwrap();
        drop(err);
        err_task.await.unwrap();
        assert_eq!(runtime().lock().unwrap().instances["DE"].error, "stderr");
        out.write_all(
            br#""data":{"count":0}}
"#,
        )
        .await
        .unwrap();
        drop(out);
        out_task.await.unwrap();
        assert_eq!(
            runtime().lock().unwrap().instances["DE"].state,
            "reconnecting"
        );
        let (mut old, task) = pipe();
        install();
        old.write_all(
            br#"{"noticeType":"Alert","data":{"message":"old"}}
"#,
        )
        .await
        .unwrap();
        drop(old);
        task.await.unwrap();
        assert!(runtime().lock().unwrap().instances["DE"].error.is_empty());
        clear_test_instances();
    }

    #[tokio::test]
    async fn overlapping_exit_lookups_share_a_claim_and_late_results_cannot_replace_new_instance() {
        let _lock = VPN_TEST_LOCK.lock().await;
        let id = install();
        let claim = || {
            let mut rt = runtime().lock().unwrap();
            let inst = rt.instances.get_mut("DE").unwrap();
            inst.exit_ip.clear();
            claim_trace(inst, false)
        };
        assert!(claim());
        assert!(!claim());
        finish_trace("DE", id, None);
        assert!(claim());
        let next = install();
        assert!(claim());
        let result = || {
            Some(EgressInfo {
                ip: "192.0.2.2".into(),
                loc: "DE".into(),
                colo: String::new(),
                warp: String::new(),
            })
        };
        finish_trace("DE", id, result());
        {
            let rt = runtime().lock().unwrap();
            assert!(rt.instances["DE"].exit_ip.is_empty());
            assert!(rt.instances["DE"].tracing);
        }
        finish_trace("DE", next, result());
        assert_eq!(
            runtime().lock().unwrap().instances["DE"].exit_ip,
            "192.0.2.2"
        );
        clear_test_instances();
        finish_trace("DE", next, result());
        assert!(runtime().lock().unwrap().instances.is_empty());
    }
}
