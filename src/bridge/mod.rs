pub mod types;

pub use types::{
    is_authorized_actor, now_epoch_ms, ApprovalDecision, ApprovalRequest, ModalField, ModalRequest,
    ModalSubmission,
};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{oneshot, RwLock};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::{BotError, BotResult};

struct PendingApproval {
    request: ApprovalRequest,
    tx: oneshot::Sender<ApprovalDecision>,
}

struct PendingModal {
    request: ModalRequest,
    tx: oneshot::Sender<ModalSubmission>,
}

/// Thread-safe async `oneshot` bridge for Discord approval cards and modal forms.
///
/// Each pending request holds a single-use `oneshot::Sender` behind a
/// `tokio::sync::RwLock<HashMap<String, ...>>`, ensuring at-most-once resolution
/// and authorization checks before consuming the sender.
#[derive(Clone)]
pub struct InteractionBridge {
    approvals: Arc<RwLock<HashMap<String, PendingApproval>>>,
    modals: Arc<RwLock<HashMap<String, PendingModal>>>,
    default_ttl: Duration,
}

impl Default for InteractionBridge {
    fn default() -> Self {
        Self::new(Duration::from_secs(300))
    }
}

impl InteractionBridge {
    /// Create a new `InteractionBridge` with the given default request TTL.
    pub fn new(default_ttl: Duration) -> Self {
        Self {
            approvals: Arc::new(RwLock::new(HashMap::new())),
            modals: Arc::new(RwLock::new(HashMap::new())),
            default_ttl,
        }
    }

    /// Create a new `InteractionBridge` using a TTL in seconds.
    pub fn with_default_ttl_secs(ttl_secs: u64) -> Self {
        Self::new(Duration::from_secs(ttl_secs))
    }

    /// Return the configured default TTL.
    pub fn default_ttl(&self) -> Duration {
        self.default_ttl
    }

    /// Register a new pending approval request and return its metadata + receiver.
    pub async fn register_approval(
        &self,
        channel_id: u64,
        authorized_user_id: Option<u64>,
        tool_name: impl Into<String>,
        summary: impl Into<String>,
        details: Option<String>,
        ttl: Option<Duration>,
    ) -> (ApprovalRequest, oneshot::Receiver<ApprovalDecision>) {
        let id = Uuid::new_v4().to_string();
        let now = now_epoch_ms();
        let effective_ttl = ttl.unwrap_or(self.default_ttl);
        let expires_at_ms = now + effective_ttl.as_millis() as i64;

        let request = ApprovalRequest {
            id: id.clone(),
            channel_id,
            authorized_user_id,
            tool_name: tool_name.into(),
            summary: summary.into(),
            details,
            message_id: None,
            created_at_ms: now,
            expires_at_ms,
        };

        let (tx, rx) = oneshot::channel();
        let mut guard = self.approvals.write().await;
        guard.insert(
            id,
            PendingApproval {
                request: request.clone(),
                tx,
            },
        );

        (request, rx)
    }

    /// Associate the posted Discord `message_id` with a pending approval request.
    pub async fn set_approval_message_id(&self, id: &str, message_id: u64) {
        let mut guard = self.approvals.write().await;
        if let Some(entry) = guard.get_mut(id) {
            entry.request.message_id = Some(message_id);
        }
    }

    /// Fetch a snapshot of a pending approval request without consuming it.
    pub async fn get_approval(&self, id: &str) -> Option<ApprovalRequest> {
        let guard = self.approvals.read().await;
        guard.get(id).map(|entry| entry.request.clone())
    }

    /// List all currently pending approval requests.
    pub async fn list_pending_approvals(&self) -> Vec<ApprovalRequest> {
        let guard = self.approvals.read().await;
        guard.values().map(|entry| entry.request.clone()).collect()
    }

    /// Resolve a pending approval request if the actor is authorized.
    ///
    /// Authorization is checked *before* removing the entry so an unauthorized
    /// click does not consume or invalidate the pending `oneshot::Sender`.
    pub async fn resolve_approval(
        &self,
        id: &str,
        actor_user_id: u64,
        is_guild_moderator: bool,
        approved: bool,
        reason: Option<String>,
    ) -> BotResult<ApprovalRequest> {
        let mut guard = self.approvals.write().await;
        let authorized_user_id = match guard.get(id) {
            Some(entry) => entry.request.authorized_user_id,
            None => {
                return Err(BotError::Bridge(format!(
                    "Approval request '{id}' not found or already resolved"
                )));
            }
        };

        if !is_authorized_actor(authorized_user_id, actor_user_id, is_guild_moderator) {
            return Err(BotError::Bridge(format!(
                "User {actor_user_id} is not authorized to resolve approval '{id}'"
            )));
        }

        let entry = guard.remove(id).ok_or_else(|| {
            BotError::Bridge(format!(
                "Approval request '{id}' not found or already resolved"
            ))
        })?;

        let decision = if approved {
            ApprovalDecision::Approved {
                resolved_by: actor_user_id,
            }
        } else {
            ApprovalDecision::Denied {
                resolved_by: actor_user_id,
                reason,
            }
        };

        let _ = entry.tx.send(decision);
        Ok(entry.request)
    }

    /// Cancel and remove a pending approval request without resolving it.
    pub async fn cancel_approval(&self, id: &str) -> Option<ApprovalRequest> {
        let mut guard = self.approvals.write().await;
        guard.remove(id).map(|entry| entry.request)
    }

    /// Await an approval decision with timeout, cleaning up the pending entry on expiry.
    pub async fn await_approval(
        &self,
        id: &str,
        rx: oneshot::Receiver<ApprovalDecision>,
        ttl: Option<Duration>,
    ) -> ApprovalDecision {
        let timeout = ttl.unwrap_or(self.default_ttl);
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(decision)) => decision,
            Ok(Err(_)) | Err(_) => {
                self.cancel_approval(id).await;
                ApprovalDecision::TimedOut
            }
        }
    }

    /// Register a new pending modal input request and return its metadata + receiver.
    pub async fn register_modal(
        &self,
        channel_id: u64,
        authorized_user_id: Option<u64>,
        title: impl Into<String>,
        fields: Vec<ModalField>,
        ttl: Option<Duration>,
    ) -> (ModalRequest, oneshot::Receiver<ModalSubmission>) {
        let id = Uuid::new_v4().to_string();
        let now = now_epoch_ms();
        let effective_ttl = ttl.unwrap_or(self.default_ttl);
        let expires_at_ms = now + effective_ttl.as_millis() as i64;

        let request = ModalRequest {
            id: id.clone(),
            channel_id,
            authorized_user_id,
            title: title.into(),
            fields,
            message_id: None,
            created_at_ms: now,
            expires_at_ms,
        };

        let (tx, rx) = oneshot::channel();
        let mut guard = self.modals.write().await;
        guard.insert(
            id,
            PendingModal {
                request: request.clone(),
                tx,
            },
        );

        (request, rx)
    }

    /// Associate the posted Discord `message_id` with a pending modal request.
    pub async fn set_modal_message_id(&self, id: &str, message_id: u64) {
        let mut guard = self.modals.write().await;
        if let Some(entry) = guard.get_mut(id) {
            entry.request.message_id = Some(message_id);
        }
    }

    /// Fetch a pending modal request so the handler can open the Discord modal form.
    pub async fn get_modal(&self, id: &str) -> Option<ModalRequest> {
        let guard = self.modals.read().await;
        guard.get(id).map(|entry| entry.request.clone())
    }

    /// List all currently pending modal requests.
    pub async fn list_pending_modals(&self) -> Vec<ModalRequest> {
        let guard = self.modals.read().await;
        guard.values().map(|entry| entry.request.clone()).collect()
    }

    /// Resolve a pending modal request with submitted field values.
    ///
    /// Authorization is checked *before* removing the entry so an unauthorized
    /// submission cannot consume the pending `oneshot::Sender`.
    pub async fn resolve_modal(
        &self,
        id: &str,
        actor_user_id: u64,
        is_guild_moderator: bool,
        values: HashMap<String, String>,
    ) -> BotResult<ModalRequest> {
        let mut guard = self.modals.write().await;
        let authorized_user_id = match guard.get(id) {
            Some(entry) => entry.request.authorized_user_id,
            None => {
                return Err(BotError::Bridge(format!(
                    "Modal request '{id}' not found or already resolved"
                )));
            }
        };

        if !is_authorized_actor(authorized_user_id, actor_user_id, is_guild_moderator) {
            return Err(BotError::Bridge(format!(
                "User {actor_user_id} is not authorized to submit modal '{id}'"
            )));
        }

        let entry = guard.remove(id).ok_or_else(|| {
            BotError::Bridge(format!(
                "Modal request '{id}' not found or already resolved"
            ))
        })?;

        let submission = ModalSubmission {
            request_id: id.to_string(),
            submitted_by: actor_user_id,
            values,
        };
        let _ = entry.tx.send(submission);
        Ok(entry.request)
    }

    /// Cancel and remove a pending modal request without resolving it.
    pub async fn cancel_modal(&self, id: &str) -> Option<ModalRequest> {
        let mut guard = self.modals.write().await;
        guard.remove(id).map(|entry| entry.request)
    }

    /// Await a modal submission with timeout, cleaning up the pending entry on expiry.
    pub async fn await_modal(
        &self,
        id: &str,
        rx: oneshot::Receiver<ModalSubmission>,
        ttl: Option<Duration>,
    ) -> BotResult<ModalSubmission> {
        let timeout = ttl.unwrap_or(self.default_ttl);
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(submission)) => Ok(submission),
            Ok(Err(_)) => {
                self.cancel_modal(id).await;
                Err(BotError::Bridge(format!(
                    "Modal request '{id}' was cancelled before submission"
                )))
            }
            Err(_) => {
                self.cancel_modal(id).await;
                Err(BotError::Timeout)
            }
        }
    }

    /// Remove and expire any pending approval or modal entries past their `expires_at_ms`.
    ///
    /// Returns the expired `(approvals, modals)` so callers can optionally update
    /// orphaned Discord messages.
    pub async fn reap_expired(&self) -> (Vec<ApprovalRequest>, Vec<ModalRequest>) {
        let now = now_epoch_ms();
        let expired_approvals = Self::reap_approvals_at(&self.approvals, now).await;
        let expired_modals = Self::reap_modals_at(&self.modals, now).await;
        (expired_approvals, expired_modals)
    }

    async fn reap_approvals_at(
        map: &RwLock<HashMap<String, PendingApproval>>,
        now_ms: i64,
    ) -> Vec<ApprovalRequest> {
        let mut guard = map.write().await;
        let expired_ids: Vec<String> = guard
            .iter()
            .filter(|(_, entry)| entry.request.expires_at_ms <= now_ms)
            .map(|(id, _)| id.clone())
            .collect();

        let mut expired = Vec::with_capacity(expired_ids.len());
        for id in expired_ids {
            if let Some(entry) = guard.remove(&id) {
                let _ = entry.tx.send(ApprovalDecision::TimedOut);
                expired.push(entry.request);
            }
        }
        expired
    }

    async fn reap_modals_at(
        map: &RwLock<HashMap<String, PendingModal>>,
        now_ms: i64,
    ) -> Vec<ModalRequest> {
        let mut guard = map.write().await;
        let expired_ids: Vec<String> = guard
            .iter()
            .filter(|(_, entry)| entry.request.expires_at_ms <= now_ms)
            .map(|(id, _)| id.clone())
            .collect();

        let mut expired = Vec::with_capacity(expired_ids.len());
        for id in expired_ids {
            if let Some(entry) = guard.remove(&id) {
                expired.push(entry.request);
            }
        }
        expired
    }

    /// Spawn a background reaper task that periodically expires stale entries.
    pub fn spawn_reaper(&self, interval: Duration) -> JoinHandle<()> {
        let bridge = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let (expired_approvals, expired_modals) = bridge.reap_expired().await;
                if !expired_approvals.is_empty() || !expired_modals.is_empty() {
                    tracing::debug!(
                        approvals = expired_approvals.len(),
                        modals = expired_modals.len(),
                        "Reaped expired InteractionBridge entries"
                    );
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_approval_resolution_approved_and_denied() {
        let bridge = InteractionBridge::default();

        let (req, rx) = bridge
            .register_approval(100, Some(42), "shell_exec", "Run cargo test", None, None)
            .await;

        let resolved = bridge
            .resolve_approval(&req.id, 42, false, true, None)
            .await
            .expect("authorized user should resolve");
        assert_eq!(resolved.id, req.id);

        let decision = rx.await.expect("oneshot should deliver decision");
        assert_eq!(decision, ApprovalDecision::Approved { resolved_by: 42 });
        assert!(decision.is_approved());

        let (req2, rx2) = bridge
            .register_approval(100, Some(42), "git_push", "Push branch", None, None)
            .await;
        bridge
            .resolve_approval(&req2.id, 42, false, false, Some("Not ready".into()))
            .await
            .expect("authorized user should deny");
        let decision2 = rx2.await.expect("oneshot should deliver denial");
        assert_eq!(
            decision2,
            ApprovalDecision::Denied {
                resolved_by: 42,
                reason: Some("Not ready".into()),
            }
        );
        assert!(!decision2.is_approved());
    }

    #[tokio::test]
    async fn test_approval_double_resolve_prevented() {
        let bridge = InteractionBridge::default();
        let (req, rx) = bridge
            .register_approval(100, Some(42), "fs_write", "Write config", None, None)
            .await;

        bridge
            .resolve_approval(&req.id, 42, false, true, None)
            .await
            .expect("first resolve succeeds");

        let second = bridge
            .resolve_approval(&req.id, 42, false, false, None)
            .await;
        assert!(second.is_err(), "second resolve must fail");

        let decision = rx.await.expect("receiver gets first decision");
        assert_eq!(decision, ApprovalDecision::Approved { resolved_by: 42 });
    }

    #[tokio::test]
    async fn test_approval_unauthorized_user_rejected_without_consuming() {
        let bridge = InteractionBridge::default();
        let (req, rx) = bridge
            .register_approval(100, Some(42), "shell_exec", "rm -rf target", None, None)
            .await;

        // Unauthorized user attempts to approve
        let err = bridge
            .resolve_approval(&req.id, 999, false, true, None)
            .await
            .expect_err("unauthorized user must be rejected");
        assert!(matches!(err, BotError::Bridge(_)));

        // Pending entry must still be intact for the authorized user
        assert!(bridge.get_approval(&req.id).await.is_some());

        bridge
            .resolve_approval(&req.id, 42, false, true, None)
            .await
            .expect("authorized user can still resolve after rejected attempt");
        assert_eq!(
            rx.await.unwrap(),
            ApprovalDecision::Approved { resolved_by: 42 }
        );
    }

    #[tokio::test]
    async fn test_approval_moderator_override_allowed() {
        let bridge = InteractionBridge::default();
        let (req, rx) = bridge
            .register_approval(100, Some(42), "shell_exec", "Restart service", None, None)
            .await;

        bridge
            .resolve_approval(&req.id, 777, true, true, None)
            .await
            .expect("guild moderator should be authorized");
        assert_eq!(
            rx.await.unwrap(),
            ApprovalDecision::Approved { resolved_by: 777 }
        );
    }

    #[tokio::test]
    async fn test_approval_timeout_expiry_and_cleanup() {
        let bridge = InteractionBridge::new(Duration::from_millis(25));
        let (req, rx) = bridge
            .register_approval(100, Some(42), "shell_exec", "Slow check", None, None)
            .await;

        let decision = bridge
            .await_approval(&req.id, rx, Some(Duration::from_millis(25)))
            .await;
        assert_eq!(decision, ApprovalDecision::TimedOut);
        assert!(bridge.get_approval(&req.id).await.is_none());
        assert!(bridge.list_pending_approvals().await.is_empty());
    }

    #[tokio::test]
    async fn test_reap_expired_clears_stale_entries() {
        let bridge = InteractionBridge::new(Duration::from_millis(10));
        let (req, rx) = bridge
            .register_approval(
                100,
                Some(42),
                "shell_exec",
                "Expire me",
                None,
                Some(Duration::from_millis(10)),
            )
            .await;
        let (modal_req, modal_rx) = bridge
            .register_modal(
                100,
                Some(42),
                "Expire modal",
                vec![ModalField::short("name", "Name")],
                Some(Duration::from_millis(10)),
            )
            .await;

        tokio::time::sleep(Duration::from_millis(25)).await;
        let (expired_approvals, expired_modals) = bridge.reap_expired().await;

        assert_eq!(expired_approvals.len(), 1);
        assert_eq!(expired_approvals[0].id, req.id);
        assert_eq!(expired_modals.len(), 1);
        assert_eq!(expired_modals[0].id, modal_req.id);

        assert_eq!(rx.await.unwrap(), ApprovalDecision::TimedOut);
        assert!(modal_rx.await.is_err());
        assert!(bridge.list_pending_approvals().await.is_empty());
        assert!(bridge.list_pending_modals().await.is_empty());
    }

    #[tokio::test]
    async fn test_modal_registration_lookup_and_resolution() {
        let bridge = InteractionBridge::default();
        let (req, rx) = bridge
            .register_modal(
                200,
                Some(55),
                "Deploy Config",
                vec![ModalField::short("env", "Environment")],
                None,
            )
            .await;

        bridge.set_modal_message_id(&req.id, 98765).await;
        let fetched = bridge.get_modal(&req.id).await.expect("modal should exist");
        assert_eq!(fetched.message_id, Some(98765));

        let mut values = HashMap::new();
        values.insert("env".to_string(), "staging".to_string());
        bridge
            .resolve_modal(&req.id, 55, false, values)
            .await
            .expect("authorized user submits modal");

        let submission = rx.await.expect("submission delivered");
        assert_eq!(submission.request_id, req.id);
        assert_eq!(submission.submitted_by, 55);
        assert_eq!(
            submission.values.get("env").map(String::as_str),
            Some("staging")
        );
    }

    #[tokio::test]
    async fn test_modal_double_resolve_and_unauthorized_rejected() {
        let bridge = InteractionBridge::default();
        let (req, rx) = bridge
            .register_modal(
                200,
                Some(55),
                "API Key",
                vec![ModalField::short("key", "Key")],
                None,
            )
            .await;

        let err = bridge
            .resolve_modal(&req.id, 111, false, HashMap::new())
            .await
            .expect_err("unauthorized submitter must be rejected");
        assert!(matches!(err, BotError::Bridge(_)));

        let mut values = HashMap::new();
        values.insert("key".to_string(), "secret".to_string());
        bridge
            .resolve_modal(&req.id, 55, false, values)
            .await
            .expect("authorized submitter succeeds");

        let dup = bridge
            .resolve_modal(&req.id, 55, false, HashMap::new())
            .await;
        assert!(dup.is_err(), "double modal submit must fail");
        assert!(rx.await.is_ok());
    }

    #[tokio::test]
    async fn test_modal_timeout_expiry() {
        let bridge = InteractionBridge::new(Duration::from_millis(20));
        let (req, rx) = bridge
            .register_modal(200, Some(55), "Timeout Modal", vec![], None)
            .await;

        let res = bridge
            .await_modal(&req.id, rx, Some(Duration::from_millis(20)))
            .await;
        assert!(matches!(res, Err(BotError::Timeout)));
        assert!(bridge.get_modal(&req.id).await.is_none());
    }
}
