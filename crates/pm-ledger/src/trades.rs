//! Exact execution identity shared by the one cash/instrument portfolio owner.
//! Keep full IDs; never deduplicate or allocate balances by a truncated hash.
use pm_types::{IntentId, TypesError};

/// Exact opaque identity, without truncation or hash-based deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExecutionKey {
    order: IntentId,
    id: [u8; 128],
    length: u8,
}
impl ExecutionKey {
    pub fn order(self) -> IntentId {
        self.order
    }
    pub fn trade_id(&self) -> Result<&[u8], TypesError> {
        self.id
            .get(..usize::from(self.length))
            .ok_or(TypesError::Format)
    }
    pub fn new(order: IntentId, id: &[u8]) -> Result<Self, TypesError> {
        if id.is_empty() || id.len() > 128 || !id.iter().all(u8::is_ascii_graphic) {
            return Err(TypesError::Format);
        }
        let length = u8::try_from(id.len()).map_err(|_| TypesError::Overflow)?;
        let mut bytes = [0; 128];
        for (out, byte) in bytes.iter_mut().zip(id) {
            *out = *byte;
        }
        Ok(Self {
            order,
            id: bytes,
            length,
        })
    }
}

#[cfg(feature = "account-checkpoint")]
impl serde::Serialize for ExecutionKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let id = self
            .trade_id()
            .map_err(|_| serde::ser::Error::custom("invalid execution id"))?;
        (self.order.get(), id).serialize(serializer)
    }
}

#[cfg(feature = "account-checkpoint")]
impl<'de> serde::Deserialize<'de> for ExecutionKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (order, id) = <(u64, alloc::vec::Vec<u8>)>::deserialize(deserializer)?;
        IntentId::new(order)
            .and_then(|order| Self::new(order, &id))
            .map_err(|_| serde::de::Error::custom("invalid execution key"))
    }
}
