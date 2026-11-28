//! Administrative command path; the journal lock owns each complete attempt.
use super::*;
use crate::authorizations::Event as AuthorizationEvent;

impl Engine {
    pub(super) fn record_authorizations(&mut self, event: AuthorizationEvent) -> Result<()> {
        let round = matches!(event, AuthorizationEvent::Round { .. });
        let record = self.account.plan_authorizations(event)?;
        append(&mut self.writer, 13, &record)?;
        commit(&mut self.writer)?;
        if round {
            checkpoint("after-authorization-round-commit")?;
        }
        self.account.apply_authorizations(&record)
    }
    pub(super) fn tick_authorizations(&mut self) -> Result<()> {
        if let Some(tracking) = &self.account.authorizations {
            let at = transport::timestamp()?;
            if at != tracking.as_of {
                self.record_authorizations(AuthorizationEvent::Tick { at })?;
            }
        }
        Ok(())
    }
    pub(super) fn check_authorizations(&mut self, path: &Path) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Providers {
            providers: [String; 2],
        }
        let providers: Providers = serde_json::from_slice(&read_input(path)?)?;
        let rpc = pm_venue::AuthorizationRpc::for_positions(
            &providers.providers,
            self.account.identity.wallet_signer,
            self.account.identity.positions()?,
        )?;
        self.tick_balances()?;
        self.tick_authorizations()?;
        if let Some(tracking) = &self.account.authorizations {
            require(
                &tracking.binding == rpc.binding(),
                "authorization provider configuration changed",
            )?;
        } else {
            self.record_authorizations(AuthorizationEvent::Bind {
                at: transport::timestamp()?,
                binding: rpc.binding().clone(),
            })?;
        }
        let context = self.account.authorization_context()?;
        self.record_authorizations(AuthorizationEvent::Begin {
            at: transport::timestamp()?,
            context,
        })?;
        checkpoint("after-authorization-begin")?;
        let start = std::time::Instant::now();
        let challenge = crate::identity::authorization_challenge(context)?;
        let evidence = rpc.read(&challenge);
        drop(challenge);
        let elapsed_ms = u64::try_from(start.elapsed().as_millis())
            .map_err(|_| Error::Invalid("authorization duration overflow"))?;
        let at = transport::timestamp()?;
        checkpoint("after-authorization-read")?;
        self.record_authorizations(AuthorizationEvent::Round {
            at,
            elapsed_ms,
            evidence: Box::new(evidence),
        })
    }
}
