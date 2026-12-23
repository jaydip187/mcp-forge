//! The operator's own branding (hosted): one settings row and up to three
//! images, read and written by the operator role only.

use forge_core::{BrandImage, ImageInfo, InstallBranding};
use ring::digest::{digest, SHA256};

use crate::{now, OperatorStore, StoreError};

/// A stored image, without its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrandImageInfo {
    pub kind: BrandImage,
    pub content_type: String,
    pub width: u32,
    pub height: u32,
    /// In bytes.
    pub size: u64,
    /// Changes with the bytes.
    pub version: String,
}

type Row = (String, String, i32, i32, i32, String);
const COLUMNS: &str = "kind, content_type, width, height, length(bytes), version";

fn from_row(
    (kind, content_type, width, height, size, version): Row,
) -> Result<BrandImageInfo, StoreError> {
    let bad = || StoreError::Corrupt("operator branding image".into());
    Ok(BrandImageInfo {
        kind: BrandImage::ALL
            .into_iter()
            .find(|k| k.as_str() == kind)
            .ok_or_else(bad)?,
        content_type,
        width: width.try_into().map_err(|_| bad())?,
        height: height.try_into().map_err(|_| bad())?,
        size: size.try_into().map_err(|_| bad())?,
        version,
    })
}

impl OperatorStore {
    /// The settings (defaults when nothing was set) and what images exist.
    pub async fn install_branding(
        &self,
    ) -> Result<(InstallBranding, Vec<BrandImageInfo>), StoreError> {
        let settings: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT settings FROM install_branding")
                .fetch_optional(self.pool())
                .await?;
        let settings = settings
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| StoreError::Corrupt(format!("operator branding: {e}")))?
            .unwrap_or_default();
        let rows: Vec<Row> = sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM install_brand_images ORDER BY kind"
        ))
        .fetch_all(self.pool())
        .await?;
        let images = rows.into_iter().map(from_row).collect::<Result<_, _>>()?;
        Ok((settings, images))
    }

    pub async fn put_install_branding(&self, b: &InstallBranding) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO install_branding (settings, updated_at) VALUES ($1, $2) \
             ON CONFLICT (id) DO UPDATE SET settings = $1, updated_at = $2",
        )
        .bind(serde_json::to_value(b).map_err(|e| StoreError::Corrupt(e.to_string()))?)
        .bind(now())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn brand_image(
        &self,
        kind: BrandImage,
    ) -> Result<Option<(BrandImageInfo, Vec<u8>)>, StoreError> {
        // One statement: the version always belongs to these bytes.
        let row: Option<(String, i32, i32, String, Vec<u8>)> = sqlx::query_as(
            "SELECT content_type, width, height, version, bytes \
             FROM install_brand_images WHERE kind = $1",
        )
        .bind(kind.as_str())
        .fetch_optional(self.pool())
        .await?;
        row.map(|(content_type, width, height, version, bytes)| {
            let size = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
            let kind = kind.as_str().to_owned();
            Ok((
                from_row((kind, content_type, width, height, size, version))?,
                bytes,
            ))
        })
        .transpose()
    }

    /// Stores an image the caller has checked; returns its version.
    pub async fn put_brand_image(
        &self,
        kind: BrandImage,
        info: &ImageInfo,
        bytes: &[u8],
    ) -> Result<String, StoreError> {
        let version = hex::encode(&digest(&SHA256, bytes).as_ref()[..8]);
        let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        sqlx::query(
            "INSERT INTO install_brand_images \
             (kind, content_type, width, height, version, bytes, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (kind) DO UPDATE SET \
             content_type = $2, width = $3, height = $4, version = $5, bytes = $6, updated_at = $7",
        )
        .bind(kind.as_str())
        .bind(info.content_type)
        .bind(side(info.width))
        .bind(side(info.height))
        .bind(&version)
        .bind(bytes)
        .bind(now())
        .execute(self.pool())
        .await?;
        Ok(version)
    }

    pub async fn delete_brand_image(&self, kind: BrandImage) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM install_brand_images WHERE kind = $1")
            .bind(kind.as_str())
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Back to nothing set, settings and images together.
    pub async fn reset_install_branding(&self) -> Result<(), StoreError> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM install_branding")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM install_brand_images")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
