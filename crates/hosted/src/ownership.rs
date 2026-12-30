//! Choosing who manages each secret of a project, and saving what the choice
//! brings: the owners and the operator's values.

use std::collections::{BTreeMap, BTreeSet};

use forge_core::{SecretOwner, TenantId, ValidationErrors};
use forge_store::{is_valid_secret_name, OwnerChange, Seal, SecretOwners, SecretPlace};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::rotation::RotateError;
use crate::sealing::seal;
use crate::secrets::SealedSecretResolver;

/// The longest value a secret may have.
pub const MAX_SECRET_BYTES: usize = 16 * 1024;

/// Whether a value may be stored as a secret. The message never quotes it.
pub fn check_secret_value(value: &str) -> Result<(), String> {
    if (1..=MAX_SECRET_BYTES).contains(&value.len()) {
        Ok(())
    } else {
        Err(format!("must be 1 to {MAX_SECRET_BYTES} bytes"))
    }
}

/// The owner of one secret, and the operator's value for it if sent. No
/// `Debug`: it holds the value.
pub struct SecretPick {
    pub owner: SecretOwner,
    pub value: Option<String>,
}

/// The two request fields about owners. Flattened into request bodies.
#[derive(Default)]
pub struct SecretChoice {
    pub secrets: Option<BTreeMap<String, SecretPick>>,
    pub new_secret_owner: Option<SecretOwner>,
}

// Read by hand: serde's own type errors quote what was sent, which may be a
// secret, and a rejected request answers with that text.
const BAD_CHOICE: &str = "the request must be an object";
const BAD_SECRETS: &str = "`secrets` must be an object of secret names";
const BAD_PICK: &str = "each secret must be an object with `owner` (tenant or operator) \
                        and an optional text `value`";
const BAD_NEW_OWNER: &str = "`new_secret_owner` must be tenant or operator";

impl<'de> Deserialize<'de> for SecretChoice {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Any input is a `Value`, so no error is made from it here. Flattened,
        // this is every field the outer body didn't take.
        Self::from_json(Value::deserialize(d)?).map_err(D::Error::custom)
    }
}

impl SecretChoice {
    fn from_json(body: Value) -> Result<Self, &'static str> {
        let Value::Object(mut body) = body else {
            return Err(BAD_CHOICE);
        };
        let secrets = match body.remove("secrets") {
            None | Some(Value::Null) => None,
            Some(Value::Object(picks)) => Some(
                picks
                    .into_iter()
                    .map(|(name, pick)| Some((name, SecretPick::from_json(pick)?)))
                    .collect::<Option<_>>()
                    .ok_or(BAD_PICK)?,
            ),
            Some(_) => return Err(BAD_SECRETS),
        };
        let new_secret_owner = match body.remove("new_secret_owner") {
            None | Some(Value::Null) => None,
            Some(owner) => Some(parse_owner(&owner).ok_or(BAD_NEW_OWNER)?),
        };
        Ok(Self {
            secrets,
            new_secret_owner,
        })
    }
}

impl SecretPick {
    /// `None` for anything but a pick, unknown fields included: a misspelt
    /// `value` must not be dropped.
    fn from_json(pick: Value) -> Option<Self> {
        let Value::Object(mut pick) = pick else {
            return None;
        };
        let owner = parse_owner(&pick.remove("owner")?)?;
        let value = match pick.remove("value") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value),
            Some(_) => return None,
        };
        pick.is_empty().then_some(Self { owner, value })
    }
}

fn parse_owner(owner: &Value) -> Option<SecretOwner> {
    owner.as_str()?.parse().ok()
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

    /// Checks the picks against the names the project uses, so that saving
    /// them isn't refused.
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
            if !is_valid_secret_name(name) {
                errors.push(
                    format!("secrets.{name}"),
                    "must be 1–64 characters of letters, digits, `_`, `.` or `-`",
                );
                continue;
            }
            let Some(value) = &pick.value else { continue };
            let field = format!("secrets.{name}.value");
            if pick.owner == SecretOwner::Tenant {
                errors.push(field, "only allowed for a secret you manage");
            } else if let Err(why) = check_secret_value(value) {
                errors.push(field, why);
            }
        }
        errors.into_result()
    }

    /// The owners after [`save_choice`](SealedSecretResolver::save_choice)
    /// on a project with owners `now` that uses the names `in_use`. A new
    /// default for new secrets leaves those with the owner they had.
    pub fn over(&self, now: &SecretOwners, in_use: &BTreeSet<String>) -> SecretOwners {
        let new = self.new_secret_owner.unwrap_or(now.new);
        let mut named = now.named.clone();
        if new != now.new {
            for name in in_use {
                named.entry(name.clone()).or_insert(now.new);
            }
        }
        named.extend(self.named());
        SecretOwners { new, named }
    }

    /// For importing over a project: every name in `used` that is neither
    /// picked nor already in use goes to the new owner too, if one is set.
    /// Saving alone would leave the ones the import brought with the old
    /// owner.
    pub fn with_defaults(mut self, used: &BTreeSet<String>, in_use: &BTreeSet<String>) -> Self {
        let Some(owner) = self.new_secret_owner else {
            return self;
        };
        for name in used.difference(in_use) {
            self.secrets
                .get_or_insert_with(BTreeMap::new)
                .entry(name.clone())
                .or_insert(SecretPick { owner, value: None });
        }
        self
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
    /// What saving the choice changes, ready to be stored: this gets the key
    /// its values are sealed with. The caller has checked the choice.
    pub async fn owner_change(
        &self,
        tenant: TenantId,
        c: &SecretChoice,
        by: &str,
    ) -> Result<OwnerChange, RotateError> {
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
        Ok(OwnerChange {
            new: c.new_secret_owner,
            named: c.named(),
            values,
            by: Some(by.to_owned()),
        })
    }

    /// Saves the chosen owners and values of a project, all or nothing. The
    /// caller has checked the choice.
    pub async fn save_choice(
        &self,
        tenant: TenantId,
        project: Uuid,
        c: &SecretChoice,
        by: &str,
    ) -> Result<(), RotateError> {
        let change = self.owner_change(tenant, c, by).await?;
        let ts = self.store.tenant(tenant);
        ts.change_secret_owners(project, change).await?;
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
