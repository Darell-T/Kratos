use serde::de::{Deserializer, Error};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ContextLimit(i64);

impl ContextLimit {
    pub fn new(tokens: u64) -> Option<ContextLimit> {
        i64::try_from(tokens)
            .ok()
            .and_then(ContextLimit::from_stored)
    }

    pub fn from_stored(tokens: i64) -> Option<ContextLimit> {
        (tokens > 0).then_some(ContextLimit(tokens))
    }

    pub fn get(self) -> u64 {
        self.0.unsigned_abs()
    }
}

impl From<ContextLimit> for i64 {
    fn from(limit: ContextLimit) -> i64 {
        limit.0
    }
}

impl<'de> Deserialize<'de> for ContextLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tokens = u64::deserialize(deserializer)?;
        ContextLimit::new(tokens)
            .ok_or_else(|| D::Error::custom(format!("must be between 1 and {}", i64::MAX)))
    }
}

#[cfg(test)]
mod tests {
    use super::ContextLimit;

    #[test]
    fn stored_context_limits_keep_the_positive_signed_range() {
        assert_eq!(ContextLimit::from_stored(-1), None);
        assert_eq!(ContextLimit::from_stored(0), None);
        assert_eq!(ContextLimit::from_stored(1).unwrap().get(), 1);
        let largest = ContextLimit::from_stored(i64::MAX).unwrap();
        assert_eq!(i64::from(largest), i64::MAX);
        assert_eq!(largest.get(), 9_223_372_036_854_775_807);
    }
}
