//! Domain events carry the name and both sides of the ownership change.
//! `None` means the domain has no owner on that side. Each present owner
//! includes its tenant identity and primary-domain status.

use laravel::event::Event;

use crate::persistent_registry::DomainOwner;

/// A proposed domain creation, with `before` set to `None`.
#[derive(Event)]
#[event(at_dispatch)]
pub struct CreatingDomain {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A persisted domain creation, with `before` set to `None`.
#[derive(Event)]
pub struct DomainCreated {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A proposed domain save.
#[derive(Event)]
#[event(at_dispatch)]
pub struct SavingDomain {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A persisted domain save.
#[derive(Event)]
pub struct DomainSaved {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A proposed domain update, including an ownership transfer.
#[derive(Event)]
#[event(at_dispatch)]
pub struct UpdatingDomain {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A persisted domain update, including an ownership transfer.
#[derive(Event)]
pub struct DomainUpdated {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A proposed domain deletion, with `after` set to `None`.
#[derive(Event)]
#[event(at_dispatch)]
pub struct DeletingDomain {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}

/// A persisted domain deletion, with `after` set to `None`.
#[derive(Event)]
pub struct DomainDeleted {
    pub name: String,
    pub before: Option<DomainOwner>,
    pub after: Option<DomainOwner>,
}
