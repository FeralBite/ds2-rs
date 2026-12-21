//! Numeric PARAM patches owned by one mod.
use crate::{ModCapability, ModError};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};

type Fields = HashMap<(String, i32, String), f64>;

/// A shared handle to one mod's in-memory overrides. Clones see the same writes.
#[derive(Clone, Debug)]
pub struct ParamOverrideRegistry {
    fields: Arc<Mutex<Fields>>,
    owner: Arc<str>,
    capabilities: BTreeSet<ModCapability>,
}

impl Default for ParamOverrideRegistry {
    fn default() -> Self {
        Self::new("standalone", ModCapability::defaults())
    }
}

impl ParamOverrideRegistry {
    pub fn new(owner: &str, capabilities: impl IntoIterator<Item = ModCapability>) -> Self {
        Self {
            fields: Arc::default(),
            owner: owner.into(),
            capabilities: capabilities.into_iter().collect(),
        }
    }

    pub(crate) fn require(&self, capability: ModCapability) -> Result<(), ModError> {
        if self.capabilities.contains(&capability) {
            Ok(())
        } else {
            Err(ModError::PermissionDenied {
                owner: self.owner.to_string(),
                capability,
            })
        }
    }

    pub fn register(&self, table: &str, row: i32, field: &str, value: f64) -> Result<(), ModError> {
        self.require(ModCapability::ParamWrite)?;
        let mut fields = self.fields.lock().map_err(|_| ModError::InvalidOverride)?;
        Self::insert(&mut fields, table, row, field, value)
    }

    fn insert(
        fields: &mut Fields,
        table: &str,
        row: i32,
        field: &str,
        value: f64,
    ) -> Result<(), ModError> {
        if [table, field]
            .iter()
            .any(|s| s.trim().is_empty() || s.len() > 128)
            || !value.is_finite()
        {
            return Err(ModError::InvalidOverride);
        }
        let key = (table.to_owned(), row, field.to_owned());

        if fields.len() >= 4096 && !fields.contains_key(&key) {
            return Err(ModError::InvalidOverride);
        }
        fields.insert(key, value);
        Ok(())
    }

    pub fn get(&self, table: &str, row: i32, field: &str) -> Option<f64> {
        self.fields
            .lock()
            .ok()?
            .get(&(table.to_owned(), row, field.to_owned()))
            .copied()
    }

    /// Validate a complete replacement before publishing any changes.
    pub fn reload<'a>(
        &self,
        entries: impl IntoIterator<Item = (&'a str, i32, &'a str, f64)>,
    ) -> Result<(), ModError> {
        self.require(ModCapability::ParamWrite)?;
        let mut next = Fields::new();
        for (table, row, field, value) in entries {
            Self::insert(&mut next, table, row, field, value)?;
        }
        *self.fields.lock().map_err(|_| ModError::InvalidOverride)? = next;
        Ok(())
    }
}
