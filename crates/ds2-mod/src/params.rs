//! Numeric PARAM patches owned by one mod.
use crate::ModError;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Fields = HashMap<(String, i32, String), f64>;

/// A shared handle to one mod's in-memory overrides. Clones see the same writes.
#[derive(Clone, Default)]
pub struct ParamOverrideRegistry(Arc<Mutex<Fields>>);

impl ParamOverrideRegistry {
    pub fn register(&self, table: &str, row: i32, field: &str, value: f64) -> Result<(), ModError> {
        let mut fields = self.0.lock().map_err(|_| ModError::InvalidOverride)?;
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
        self.0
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
        let mut next = Fields::new();
        for (table, row, field, value) in entries {
            Self::insert(&mut next, table, row, field, value)?;
        }
        *self.0.lock().map_err(|_| ModError::InvalidOverride)? = next;
        Ok(())
    }
}
