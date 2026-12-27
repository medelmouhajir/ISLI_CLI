use std::collections::HashMap;

struct Entry {
    value: String,
    inserted_at: u64,
    ttl: u64,
}

pub struct TtlCache {
    map: HashMap<String, Entry>,
}

impl TtlCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>, now: u64, ttl: u64) {
        self.map.insert(
            key.into(),
            Entry {
                value: value.into(),
                inserted_at: now,
                ttl,
            },
        );
    }

    /// Return the value if it has not expired at `now`.
    /// An entry expires when `now - inserted_at >= ttl`.
    pub fn get(&self, key: &str, now: u64) -> Option<&str> {
        let entry = self.map.get(key)?;
        // BUG: should be `< entry.ttl`, not `<= entry.ttl`.
        if now.saturating_sub(entry.inserted_at) <= entry.ttl {
            Some(&entry.value)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ttl_expiry() {
        let mut c = TtlCache::new();
        c.set("k", "v", 100, 10);
        assert_eq!(c.get("k", 109), Some("v"));
        assert_eq!(c.get("k", 110), None);
    }
}
