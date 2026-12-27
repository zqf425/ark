use ark_agent::{DenyAllGates, GateBroker};
use ark_common::Result;
use ark_delegation::ChildTurnContext;
use std::sync::Arc;

impl super::ChildTurnExecutorImpl {
    /// Resolve a ChildTurnContext before any queue wait. HTTP resume has no
    /// live dispatching turn, so its defaults come from the current thread.
    pub(super) async fn bind_settings(&self, ctx: &mut ChildTurnContext) -> Result<()> {
        let parent = self.parents.get(ctx.parent_thread_id, ctx.parent_turn_id);
        let local_parent = parent.as_ref().is_some_and(|p| p.provider.is_none());
        let (provider, model, cap) = if let Some(parent) = parent {
            ctx.interactive = parent.is_interactive();
            (parent.provider, parent.model, parent.autonomy)
        } else {
            let runtime = self.store.get_thread(ctx.parent_thread_id).await?.runtime;
            let cap = crate::wiring::autonomy_from_override_or_default(
                runtime.autonomy.as_deref(),
                &self.config.snapshot(),
            )?;
            if ctx.workspace.is_none() {
                ctx.workspace = Some(
                    runtime
                        .workspace
                        .map(Into::into)
                        .unwrap_or_else(|| self.roots.current()),
                );
            }
            (runtime.provider_id, runtime.model, cap)
        };
        let autonomy = super::capped_child_autonomy(ctx.autonomy.as_deref(), cap)?;
        ctx.autonomy = Some(autonomy.as_str().to_owned());
        let requested = ctx
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        // A legacy/local parent has no entry in the provider table. Do not
        // silently redirect its work if a default is added after turn start.
        if local_parent && requested.is_none() {
            return Ok(());
        }
        let model = super::child_model_override(
            ctx.model.as_deref(),
            requested,
            provider.as_deref(),
            model.as_deref(),
        );
        let provider = super::child_setting(requested, provider.as_deref());
        if let Some(selected) = self.provider_for(provider, model.as_deref())? {
            ctx.provider_id = Some(selected.provider_id);
            ctx.model = Some(selected.model);
        }
        Ok(())
    }

    pub(super) fn gates(
        &self,
        ctx: &ChildTurnContext,
        approvals: &ark_contract::ApprovalSettings,
    ) -> Arc<dyn GateBroker> {
        if !ctx.interactive {
            return crate::wiring::gate_broker_for_turn(true, Arc::new(DenyAllGates), approvals);
        }
        self.parents.child_gates(
            ctx.parent_thread_id,
            ctx.parent_turn_id,
            ctx.child_id,
            Arc::clone(&self.sink),
        )
    }
}
