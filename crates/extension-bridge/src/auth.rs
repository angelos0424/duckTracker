use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

fn secret() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS randomness unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn matches(value: &str, expected: &str) -> bool {
    bool::from(expected.as_bytes().ct_eq(value.as_bytes()))
}
struct OneUse {
    value: String,
    until: Instant,
}
impl OneUse {
    fn new(ttl: Duration) -> Self {
        Self {
            value: secret(),
            until: Instant::now() + ttl,
        }
    }
    fn accepts(&self, value: &str) -> bool {
        Instant::now() < self.until && matches(value, &self.value)
    }
}
#[derive(Default)]
pub(super) struct Auth {
    code: Option<OneUse>,
    attempts: u8,
    bearer: Option<String>,
    ticket: Option<OneUse>,
    pub(super) epoch: watch::Sender<u64>,
    pub(super) retired: bool,
}
impl Auth {
    pub fn approve(&mut self) -> String {
        self.approve_for(Duration::from_secs(120))
    }
    fn approve_for(&mut self, ttl: Duration) -> String {
        let code = OneUse::new(ttl);
        let out = code.value.clone();
        self.code = Some(code);
        self.attempts = 5;
        out
    }
    pub fn revoke(&mut self) {
        self.bearer = None;
        self.code = None;
        self.ticket = None;
        self.epoch.send_modify(|e| *e += 1);
    }
    pub fn pair(&mut self, code: &str) -> Option<String> {
        if self.retired || self.attempts == 0 {
            return None;
        }
        self.attempts -= 1;
        if !self.code.as_ref()?.accepts(code) {
            return None;
        }
        self.revoke();
        let token = secret();
        self.bearer = Some(token.clone());
        Some(token)
    }
    pub fn allows(&self, token: &str) -> bool {
        !self.retired && self.bearer.as_ref().is_some_and(|b| matches(token, b))
    }
    pub fn issue_ticket(&mut self) -> String {
        let t = OneUse::new(Duration::from_secs(10));
        let out = t.value.clone();
        self.ticket = Some(t);
        out
    }
    pub fn redeem(&mut self, t: &str) -> Option<watch::Receiver<u64>> {
        if self.retired || !self.ticket.as_ref()?.accepts(t) {
            return None;
        }
        self.ticket = None;
        Some(self.epoch.subscribe())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_single_use_and_guess_budget() {
        let mut a = Auth::default();
        let expired = a.approve_for(Duration::ZERO);
        assert!(a.pair(&expired).is_none());
        let c = a.approve();
        for _ in 0..5 {
            assert!(a.pair("invalid").is_none())
        }
        assert!(a.pair(&c).is_none());
        let c = a.approve();
        let t = a.pair(&c).unwrap();
        assert!(a.pair(&c).is_none());
        assert!(a.allows(&t));
        a.issue_ticket();
        a.ticket.as_mut().unwrap().until = Instant::now();
        let expired = a.ticket.as_ref().unwrap().value.clone();
        assert!(a.redeem(&expired).is_none());
        let k = a.issue_ticket();
        assert!(a.redeem(&k).is_some());
        assert!(a.redeem(&k).is_none());
        a.revoke();
        assert!(!a.allows(&t));
    }
}
