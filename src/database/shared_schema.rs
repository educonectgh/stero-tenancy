//! Explicit, validated PostgreSQL shared-table declarations and policy DDL.

use std::collections::{BTreeMap, HashSet};
use std::io::{Error, ErrorKind};

use super::postgres::identifier;

#[derive(Clone, Debug)]
pub(super) struct ParentLink {
    pub(super) table: String,
    pub(super) foreign_key: String,
}

#[derive(Clone, Debug)]
pub(super) struct OwnedTable {
    pub(super) owner: String,
    pub(super) parent: Option<ParentLink>,
}

#[derive(Clone, Debug)]
pub(super) enum Ownership {
    Tenant(OwnedTable),
    GlobalReadOnly,
}

/// One declared ordinary table in the public schema. The id is an integer
/// local key. A child carries its own owner plus a composite foreign key.
#[derive(Clone, Debug)]
pub struct SharedTable {
    name: String,
    ownership: Ownership,
}

impl SharedTable {
    /// A directly owned row with a configurable text owner column.
    pub fn direct(name: impl Into<String>, owner: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ownership: Ownership::Tenant(OwnedTable {
                owner: owner.into(),
                parent: None,
            }),
        }
    }

    /// A secondary row whose parent must have the same authenticated owner.
    /// Use a NOT NULL composite foreign key (owner, foreign_key) to the
    /// parent's (owner, id) key, not a foreign key on the local id alone.
    pub fn child(
        name: impl Into<String>,
        owner: impl Into<String>,
        parent: impl Into<String>,
        foreign_key: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            ownership: Ownership::Tenant(OwnedTable {
                owner: owner.into(),
                parent: Some(ParentLink {
                    table: parent.into(),
                    foreign_key: foreign_key.into(),
                }),
            }),
        }
    }

    /// An explicitly global, immutable lookup. This is not an RLS override
    /// on a tenant table, and the runtime role must have only read privileges.
    pub fn global_read_only(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ownership: Ownership::GlobalReadOnly,
        }
    }
}

/// Consistent ownership manifest. Construction rejects malformed identifiers,
/// duplicate declarations, missing/global parents and cyclic ownership.
#[derive(Clone, Debug)]
pub struct SharedSchema {
    pub(super) tables: BTreeMap<String, Ownership>,
}

impl SharedSchema {
    pub fn new(tables: impl IntoIterator<Item = SharedTable>) -> laravel::Result<Self> {
        let mut declarations = BTreeMap::new();
        for table in tables {
            if !identifier(&table.name) || declarations.contains_key(&table.name) {
                return Err(invalid());
            }
            if let Ownership::Tenant(owned) = &table.ownership {
                if !identifier(&owned.owner) || owned.owner == "id" {
                    return Err(invalid());
                }
                if let Some(parent) = &owned.parent
                    && (!identifier(&parent.table)
                        || !identifier(&parent.foreign_key)
                        || parent.foreign_key == "id"
                        || parent.foreign_key == owned.owner)
                {
                    return Err(invalid());
                }
            }
            declarations.insert(table.name, table.ownership);
        }
        if declarations.is_empty() {
            return Err(invalid());
        }
        for name in declarations.keys() {
            let mut seen = HashSet::new();
            let mut current = name.as_str();
            loop {
                if !seen.insert(current) {
                    return Err(invalid());
                }
                match declarations.get(current) {
                    Some(Ownership::Tenant(OwnedTable {
                        parent: Some(parent),
                        ..
                    })) => {
                        if !matches!(
                            declarations.get(&parent.table),
                            Some(Ownership::Tenant(_))
                        ) {
                            return Err(invalid());
                        }
                        current = &parent.table;
                    }
                    Some(_) => break,
                    None => return Err(invalid()),
                }
            }
        }
        Ok(Self {
            tables: declarations,
        })
    }

    pub(super) fn owned(&self, table: &str) -> Option<&OwnedTable> {
        match self.tables.get(table) {
            Some(Ownership::Tenant(owned)) => Some(owned),
            _ => None,
        }
    }

    /// Produce deterministic, administrator-reviewed DDL for declared owned
    /// tables. Apply as a trusted migration, not as the runtime login.
    /// Both a permissive and restrictive policy carry the same owner check:
    /// an additional permissive policy cannot waive this restrictive policy.
    /// Global lookups receive no generated RLS policy or grant.
    ///
    /// The migration must first create the tables, composite keys and grants.
    /// Existing policy names deliberately cause a migration failure rather
    /// than silently replacing policy definitions.
    pub fn policy_statements(&self) -> Vec<String> {
        let mut statements = Vec::new();
        for (table, ownership) in &self.tables {
            let Ownership::Tenant(owned) = ownership else {
                continue;
            };
            let relation = format!("public.\"{table}\"");
            let owner = format!("\"{table}\".\"{}\"", owned.owner);
            let mut predicate = format!(
                "{owner} = session_user::text AND current_user = session_user AND {owner} = pg_catalog.current_setting('tenancy.tenant_role', true)"
            );
            if let Some(parent) = &owned.parent {
                let parent_owned = self
                    .owned(&parent.table)
                    .expect("validated parent in ownership manifest");
                let alias = if table == "tenancy_parent" {
                    "tenancy_parent_other"
                } else {
                    "tenancy_parent"
                };
                predicate.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM public.\"{}\" AS {alias} \
                     WHERE {alias}.\"{}\" = {owner} \
                     AND {alias}.id = \"{table}\".\"{}\")",
                    parent.table, parent_owned.owner, parent.foreign_key
                ));
            }
            statements.push(format!("ALTER TABLE {relation} ENABLE ROW LEVEL SECURITY"));
            statements.push(format!("ALTER TABLE {relation} FORCE ROW LEVEL SECURITY"));
            for (name, mode) in [
                ("tenancy_admission", "PERMISSIVE"),
                ("tenancy_boundary", "RESTRICTIVE"),
            ] {
                statements.push(format!(
                    "CREATE POLICY {name} ON {relation} AS {mode} FOR ALL TO PUBLIC USING ({predicate}) WITH CHECK ({predicate})"
                ));
            }
        }
        statements
    }
}

fn invalid() -> laravel::Error {
    Error::new(ErrorKind::InvalidInput, "invalid shared table ownership manifest").into()
}
