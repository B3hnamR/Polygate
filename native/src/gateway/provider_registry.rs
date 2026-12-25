//! Unified isolated container holding all 7 native Rust provider services
//! plus the 3 VPN helper supervisors (`usque`, `psiphon`, `wireproxy`).
//! Each provider owns an independent pool and state — zero cross-provider sharing.
#![allow(dead_code)]
use super::deepai_service::DeepAiService;
use super::freebuff_service::FreebuffService;
use super::opencode_service::{OpenCodeService, ServiceConfig};
use super::pool_coordinator::PoolConfig;
use super::qwenwork_service::QwenWorkService;
use super::vpn_supervisor::{HelperKind, VpnSupervisor};
use super::workbuddy_service::WorkBuddyService;
use super::zai_service::ZaiService;
use serde_json::{Value, json};
use std::sync::Arc;

pub struct ProviderRegistry {
    pub opencode: Arc<OpenCodeService>,
    pub workbuddy: Arc<WorkBuddyService>,
    pub qwenwork: Arc<QwenWorkService>,
    pub zai: Arc<ZaiService>,
    pub deepai: Arc<DeepAiService>,
    pub freebuff: Arc<FreebuffService>,
    pub warp: Arc<VpnSupervisor>,
    pub psiphon: Arc<VpnSupervisor>,
    pub surfshark: Arc<VpnSupervisor>,
    pub zai_login: super::native_zai_login::ZaiLoginHub,
    pub deepai_login: super::native_deepai_login::DeepaiLoginHub,
    pub freebuff_login: super::native_freebuff_login::FreebuffLoginHub,
    pub qwenwork_login: super::native_qw_wb_hubs::QwenLoginHub,
    pub workbuddy_login: super::native_qw_wb_hubs::WorkBuddyLoginHub,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new(ServiceConfig::default())
    }
}

impl ProviderRegistry {
    pub fn new(opencode_config: ServiceConfig) -> Self {
        Self {
            opencode: Arc::new(OpenCodeService::new(opencode_config)),
            workbuddy: Arc::new(WorkBuddyService::new(
                "https://www.codebuddy.ai",
                "www.codebuddy.ai",
                PoolConfig::default(),
            )),
            qwenwork: Arc::new(QwenWorkService::new(
                "https://gateway.qwenwork.ai",
                PoolConfig::default(),
            )),
            zai: Arc::new(ZaiService::new(
                super::native_zai_client::ZAI_BASE,
                PoolConfig::default(),
            )),
            deepai: Arc::new(DeepAiService::new(
                "https://api.deepai.org",
                PoolConfig::default(),
            )),
            freebuff: Arc::new(FreebuffService::new(
                "https://www.codebuff.com",
                PoolConfig::default(),
            )),
            warp: Arc::new(VpnSupervisor::new(HelperKind::Usque)),
            psiphon: Arc::new(VpnSupervisor::new(HelperKind::Psiphon)),
            surfshark: Arc::new(VpnSupervisor::new(HelperKind::Wireproxy)),
            zai_login: super::native_zai_login::ZaiLoginHub::default(),
            deepai_login: super::native_deepai_login::DeepaiLoginHub::default(),
            freebuff_login: super::native_freebuff_login::FreebuffLoginHub::default(),
            qwenwork_login: super::native_qw_wb_hubs::QwenLoginHub::default(),
            workbuddy_login: super::native_qw_wb_hubs::WorkBuddyLoginHub::default(),
        }
    }

    pub fn pool_counts(&self, now_ms: u64) -> Value {
        json!({
            "workbuddy": self.workbuddy.pool.ready_count(now_ms),
            "workbuddyTotal": self.workbuddy.pool.total_count(),
            "qwenwork": self.qwenwork.pool.ready_count(now_ms),
            "qwenTotal": self.qwenwork.pool.total_count(),
            "zai": self.zai.pool.ready_count(now_ms),
            "zaiTotal": self.zai.pool.total_count(),
            "deepai": self.deepai.pool.ready_count(now_ms),
            "deepaiTotal": self.deepai.pool.total_count(),
            "freebuff": self.freebuff.pool.ready_count(now_ms),
            "freebuffTotal": self.freebuff.pool.total_count(),
        })
    }

    pub fn vpn_status(&self) -> Value {
        json!({
            "warp": self.warp.status(),
            "psiphon": self.psiphon.status(),
            "surfshark": self.surfshark.status(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pool_coordinator::PoolAccount;

    #[test]
    fn isolates_all_provider_pools_and_reports_vpn_statuses() {
        let reg = ProviderRegistry::default();
        reg.zai.pool.upsert(PoolAccount {
            id: "z1".into(),
            access_token: "t".into(),
            refresh_token: None,
            expires_at_ms: None,
            credits: Some(5.0),
            paused: false,
            disabled: false,
            exceeded: false,
            cooldown_until_ms: 0,
            last_used_ms: 0,
            in_flight: 0,
            fail_count: 0,
        });
        let counts = reg.pool_counts(1000);
        assert_eq!(counts["zai"], 1);
        assert_eq!(counts["workbuddy"], 0);
        assert_eq!(counts["qwenwork"], 0);
        assert_eq!(counts["deepai"], 0);
        assert_eq!(counts["freebuff"], 0);
        let vpn = reg.vpn_status();
        assert_eq!(vpn["warp"]["state"], "stopped");
        assert_eq!(vpn["psiphon"]["state"], "stopped");
        assert_eq!(vpn["surfshark"]["state"], "stopped");
    }
}
