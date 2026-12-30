//! Choosing who manages each secret of a project, and saving what the choice
//! brings: the owners and the operator's values.

use std::collections::{BTreeMap, BTreeSet};

use forge_core::{SecretOwner, TenantId, ValidationErrors};
use forge_store::{Seal, SecretOwners, SecretPlace};
use serde::Deserialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::rotation::RotateError;
use crate::sealing::seal;
use crate::secrets::SealedSecretResolver;

/// The longest value a secret may have.
pub const MAX_SECRET_BYTES: usize = 16 * 1024;

/// The owner of one secret, and the operator's value for it if sent. No
/// `Debug`: it holds the value.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretPick {
    pub owner: SecretOwner,
    pub value: Option<String>,
}

/// The two request fields about owners. Flattened into request bodies.
#[derive(Default, Deserialize)]
pub struct SecretChoice {
    pub secrets: Option<BTreeMap<String, SecretPick>>,
    pub new_secret_owner: Option<SecretOwner>,
}

impl SecretChoice {
    /// Neither field was sent.
    pub fn is_empty(&self) -> bool {
        self.secrets.is_none() && self.new_secret_owner.is_none()
    }

    pub fn has_values(&self) -> bool {
        self.picks().any(|(_, p)| p.value.is_some())
    }

    /// For sharing: `secrets` without `new_secret_owner` means Operator.
    pub fn for_share(mut self) -> Self {
        if self.secrets.is_some() {
            self.new_secret_owner.get_or_insert(SecretOwner::Operator);
        }
        self
    }

    /// Checks the picks against the names the project uses.
    pub fn check(&self, used: &BTreeSet<String>) -> Result<(), ValidationErrors> {
        let mut errors = ValidationErrors::default();
        for (name, pick) in self.picks() {
            if !used.contains(name) {
                errors.push(
                    format!("secrets.{name}"),
                    "the project doesn't use this secret",
                );
                continue;
            }
            let Some(value) = &pick.value else { continue };
            let field = format!("secrets.{name}.value");
            if pick.owner == SecretOwner::Tenant {
                errors.push(field, "only allowed for a secret you manage");
            } else if value.is_empty() || value.len() > MAX_SECRET_BYTES {
                errors.push(field, format!("must be 1 to {MAX_SECRET_BYTES} bytes"));
            }
        }
        errors.into_result()
    }

    /// `now` with the picks and the new default. It can't tell which names
    /// are in use, which saving a new default leaves with their owner.
    pub fn over(&self, now: &SecretOwners) -> SecretOwners {
        let mut named = now.named.clone();
        named.extend(self.named());
        SecretOwners {
            new: self.new_secret_owner.unwrap_or(now.new),
            named,
        }
    }

    /// The names with a value.
    pub fn given(&self) -> BTreeSet<String> {
        self.picks()
            .filter(|(_, p)| p.value.is_some())
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn picks(&self) -> impl Iterator<Item = (&String, &SecretPick)> {
        self.secrets.iter().flatten()
    }

    fn named(&self) -> BTreeMap<String, SecretOwner> {
        self.picks()
            .map(|(name, p)| (name.clone(), p.owner))
            .collect()
    }
}

impl SealedSecretResolver {
    /// Saves the chosen owners and values of a project, all or nothing. The
    /// caller has checked the choice.
    pub async fn save_choice(
        &self,
        tenant: TenantId,
        project: Uuid,
        c: &SecretChoice,
        by: &str,
    ) -> Result<(), RotateError> {
        let mut values: Vec<(String, Seal)> = Vec::new();
        if c.has_values() {
            let dek = self.current_key(tenant).await.map_err(RotateError::Key)?;
            for (name, pick) in c.picks() {
                let Some(value) = &pick.value else { continue };
                let (dek, value) = (dek.clone(), Zeroizing::new(value.clone()));
                values.push((
                    name.clone(),
                    Box::new(move |id, version| seal(&dek[..], tenant, id, version, &value)),
                ));
            }
        }
        self.store
            .tenant(tenant)
            .save_secret_owners(project, c.new_secret_owner, &c.named(), values, Some(by))
            .await?;
        Ok(())
    }

    /// Seals `value` as the operator's new active value of `name` in the
    /// project, which the operator must own. Returns the version.
    pub async fn put_operator(
        &self,
        tenant: TenantId,
        project: Uuid,
        name: &str,
        value: &str,
        by: &str,
    ) -> Result<i32, RotateError> {
        let dek = self.current_key(tenant).await.map_err(RotateError::Key)?;
        let version = self
            .store
            .tenant(tenant)
            .put_secret_in(
                SecretPlace::Project(project),
                name,
                |id, version| seal(&dek[..], tenant, id, version, value),
                Some(by),
            )
            .await?;
        Ok(version)
    }

    /// [`restore_previous`](Self::restore_previous) for the operator's value.
    pub async fn restore_operator(
        &self,
        tenant: TenantId,
        project: Uuid,
        name: &str,
        by: &str,
    ) -> Result<Option<i32>, RotateError> {
        let place = SecretPlace::Project(project);
        let ts = self.store.tenant(tenant);
        let Some(row) = ts.previous_secret_in(place, name).await? else {
            return Ok(None);
        };
        let value = self
            .open_row(tenant, name, &row)
            .await
            .map_err(RotateError::Key)?;
        self.put_operator(tenant, project, name, &value, by)
            .await
            .map(Some)
    }
}
