//! Commit policy input and operations before publishing; dispatch through existing permits.
//! One action per call preserves control-loop responsiveness. Replay never calls this sender.
use super::*;
use crate::automation::{Event, Input as Source};

#[cfg(test)]
#[path = "automation_tests.rs"]
pub(in crate::engine) mod tests;
impl Engine {
    pub(super) fn record_automation(&mut self, event: Event) -> Result<()> {
        self.history.check_market_admission(&self.account, &event)?;
        let (next, record) = self.account.plan_automation(event)?;
        append(&mut self.writer, 13, &record)?;
        checkpoint("before-automation-commit")?;
        commit(&mut self.writer)?;
        checkpoint("after-automation-commit")?;
        #[cfg(unix)]
        self.btc5_log_abandoned_plans(&record, &next);
        self.account = next;
        Ok(())
    }
    pub(super) fn automation_event(&mut self, at_ms: u64, input: Source) -> Result<()> {
        let sequence = self
            .account
            .automation
            .as_ref()
            .map_or(0, |s| s.sequence)
            .checked_add(1)
            .ok_or(Error::Invalid("automation sequence exhaustion"))?;
        self.record_automation(Event {
            sequence,
            at_ms,
            input,
        })
    }
    pub(super) fn automation_send_gate(&self, input: &Input) -> Result<()> {
        let now = crate::strategy_runtime::clock::Clock::new(0)?.now()?;
        self.account.automation_sendable(input, now)
    }
    pub(super) fn release_automation_cost(&mut self, at_ms: u64) -> Result<bool> {
        let Some(release) = self.account.next_automation_cost_release()? else {
            return Ok(false);
        };
        self.automation_event(at_ms, Source::ReleaseCost { release })?;
        Ok(true)
    }
    pub(super) fn dispatch_automation(&mut self, route: Transport<'_>) -> Result<bool> {
        let Some(_) = &self.account.automation else {
            return Ok(false);
        };
        let now = crate::strategy_runtime::clock::Clock::new(0)?.now()?;
        self.release_automation_cost(now)?;
        self.automation_event(now, Source::Clock)?;
        let Some((id, cancel)) = self.account.automation_action()? else {
            return Ok(false);
        };
        if cancel {
            self.cancel(route, id)?;
        } else {
            let input = self
                .account
                .execution
                .orders()
                .get(&id)
                .ok_or(Error::Invalid("automation dispatch order"))?
                .input
                .clone();
            self.place_from(route, input, true)?;
        }
        Ok(true)
    }
}
pub(super) fn run(engine: &mut Engine, command: &str, args: &[&str]) -> Result<String> {
    match (command, args) {
        ("auto-market-history", [id]) => {
            let id = id.parse().map_err(|_| Error::Invalid("historical market id"))?;
            return Ok(serde_json::to_string(&engine.history.market_view(&engine.account, id)?)?);
        },
        ("auto-parameters", []) => {
            return Ok(serde_json::to_string(&engine.account.automation
                .as_ref().ok_or(Error::Invalid("automation not bound"))?
                .effective_parameters().view()?)?);
        },
        ("auto-bind", [path]) => {
            let config = serde_json::from_slice(&read_input(Path::new(path))?)?;
            let mut namespace = [0; 32];
            fs::File::open("/dev/urandom")?.read_exact(&mut namespace)?;
            let now = crate::strategy_runtime::clock::Clock::new(0)?.now()?;
            engine.automation_event(now, Source::Bind { config, namespace })?;
        },
        ("auto-apply", [path]) => {
            let event: Event = serde_json::from_slice(&read_input(Path::new(path))?)?;
            require(!matches!(event.input, Source::Parameters { .. }), "parameters require service control")?;
            engine.record_automation(event)?;
        },
        ("auto-dispatch-clob", [path]) => {
            let client = transport::client(Path::new(path))?;
            engine.dispatch_automation(Transport::Authenticated(&client))?;
        },
        _ => return Err(Error::Invalid("auto-bind DIR CONFIG | auto-apply DIR EVENT | auto-dispatch-clob DIR CLOB | auto-resimulate DIR")),
    }
    engine.account.summary(engine.placement_hold)
}
