//! Per-session game selection. No global current game, file I/O or rendering.
#![no_std]
#![forbid(unsafe_code)]

pub mod classic;
pub mod seats;

/// The host can implement this on its own enum of unrelated game modules.
/// Module-specific settings stay typed until the session is created.
pub trait GameModule {
    fn key(&self) -> &'static str;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile<M> {
    pub id: &'static str,
    pub name: &'static str,
    /// Revision of the profile contract, independent of the launch protocol.
    pub revision: u32,
    pub module: M,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogError {
    InvalidProfile,
    DuplicateId,
}

/// Validate once when the host registers the available profiles.
#[derive(Debug)]
pub struct Catalog<'a, M> {
    entries: &'a [Profile<M>],
}

fn valid_key(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=48).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

impl<'a, M: GameModule> Catalog<'a, M> {
    pub fn new(entries: &'a [Profile<M>]) -> Result<Self, CatalogError> {
        for (i, entry) in entries.iter().enumerate() {
            if !valid_key(entry.id)
                || !valid_key(entry.module.key())
                || entry.name.trim().is_empty()
                || entry.revision == 0
            {
                return Err(CatalogError::InvalidProfile);
            }
            if entries[..i].iter().any(|other| other.id == entry.id) {
                return Err(CatalogError::DuplicateId);
            }
        }
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &'a [Profile<M>] {
        self.entries
    }

    pub fn resolve(&self, id: &str) -> Option<&'a Profile<M>> {
        self.entries.iter().find(|p| p.id == id)
    }

    /// Stage a complete set of handles before publishing the selection.
    pub fn select<R, E>(
        &self,
        id: &str,
        prepare: impl FnOnce(&Profile<M>) -> Result<R, E>,
    ) -> Result<Selection<'a, M, R>, SelectError<E>> {
        let profile = self.resolve(id).ok_or(SelectError::UnknownProfile)?;
        let resources = prepare(profile).map_err(SelectError::Prepare)?;
        Ok(Selection { profile, resources })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SelectError<E> {
    UnknownProfile,
    Prepare(E),
}

/// A pre-match selection owns its resource handles. Drop releases them.
/// Assign a newly prepared selection only on success. A match takes ownership.
#[derive(Debug)]
pub struct Selection<'a, M, R> {
    profile: &'a Profile<M>,
    resources: R,
}

impl<'a, M, R> Selection<'a, M, R> {
    pub fn profile(&self) -> &'a Profile<M> {
        self.profile
    }

    pub fn resources(&self) -> &R {
        &self.resources
    }

    pub fn into_parts(self) -> (&'a Profile<M>, R) {
        (self.profile, self.resources)
    }
}
